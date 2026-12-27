import {
  Badge,
  Button,
  Checkbox,
  Comment,
  CommentList,
  Drawer,
  Field,
  Input,
  KanbanBoard,
  Notice,
  Select,
  Textarea,
  type BadgeProps,
  type KanbanCard,
} from "@uxmichael/glut";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  addComment,
  createItem,
  deleteBoard,
  deleteItem,
  getBoard,
  KINDS,
  LANES,
  listComments,
  moveItem,
  updateItem,
  type ItemDraft,
  type Kind,
  type Lane,
  type Me,
  type OpenBoard,
  type WorkItem,
} from "../api";
import { navigate, useAction, useFailureText, useLoaded } from "../hooks";
import { formatDate, useTexts } from "../i18n";
import { Question } from "../Question";
import { BoardForm } from "./BoardForm";

const TONES: Record<Kind, BadgeProps["tone"]> = {
  epic: "brand",
  user_story: "info",
  bug: "danger",
  task: undefined,
};
/** How often the page asks for the changes of others. */
const REFRESH = 10_000;

type Open = { kind: "item"; number: number } | { kind: "new"; lane: Lane } | { kind: "settings" };

/** The items after a move, as the server orders them. */
export function moved(items: WorkItem[], number: number, lane: Lane, before: number | null): WorkItem[] {
  const item = items.find((other) => other.number === number);
  if (!item || before === number) return items;
  const others = items.filter((other) => other !== item);
  const place = others.findIndex((other) => other.number === before && other.lane === lane);
  others.splice(place < 0 ? others.length : place, 0, { ...item, lane });
  return others;
}

export function BoardPage({ id, me }: { id: string; me: Me }) {
  const t = useTexts();
  const word = useFailureText();
  const { value: board, error, reload, show } = useLoaded(useCallback(() => getBoard(id), [id]));
  const [open, setOpen] = useState<Open | null>(null);
  /** Where the user wants to go although the drawer has text that is not saved. */
  const [next, setNext] = useState<{ to: Open | null } | null>(null);
  const unsaved = useRef(false);
  const [mine, setMine] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const { failure, run } = useAction();

  useEffect(() => {
    const timer = setInterval(() => document.visibilityState === "visible" && reload(), REFRESH);
    return () => clearInterval(timer);
  }, [reload]);

  const go = (to: Open | null) => {
    unsaved.current = false;
    setNext(null);
    setDeleting(false);
    setOpen(to);
  };
  const ask = (to: Open | null) => (unsaved.current ? setNext({ to }) : go(to));
  const shown = failure ?? error;

  if (!board) return shown ? <Notice kind="danger" title={word(shown)} /> : null;

  const move = async (number: number, lane: Lane, before: number | null) => {
    show({ ...board, items: moved(board.items, number, lane, before) });
    await run(() => moveItem(id, number, lane, before));
    reload();
  };
  const cardOf = (item: WorkItem): KanbanCard => ({
    id: String(item.number),
    number: `#${item.number}`,
    kind: <Badge tone={TONES[item.kind]}>{t(`boards.kind.${item.kind}`)}</Badge>,
    title: item.title,
    detail: item.assignee ?? undefined,
    facts: item.comments > 0 ? [t("items.comments", { count: item.comments })] : [],
  });
  const lanes = LANES.map((lane) => ({
    id: lane,
    title: t(`boards.lane.${lane}`),
    hint: t(`boards.hint.${lane}`),
    cards: board.items.filter((item) => item.lane === lane && (!mine || item.assignee_id === me.id)).map(cardOf),
    action: (lane === "backlog" || lane === "ready") && (
      <Button
        small
        variant="ghost"
        aria-label={t("items.newIn", { lane: t(`boards.lane.${lane}`) })}
        onClick={() => ask({ kind: "new", lane })}
      >
        {t("items.new")}
      </Button>
    ),
  }));
  const item = open?.kind === "item" ? board.items.find(({ number }) => number === open.number) : undefined;
  const team = board.teams.find(({ id }) => id === board.team_id);
  const discard = next && (
    <Question
      title={t("items.discard")}
      note={t("items.discardNote")}
      yes={t("items.discardYes")}
      no={t("items.discardNo")}
      onYes={() => go(next.to)}
      onNo={() => setNext(null)}
    />
  );

  return (
    <>
      <header className="board-head">
        <div>
          <Button small variant="ghost" onClick={() => navigate(`/projects/${board.project.id}`)}>
            ← {board.project.name}
          </Button>
          <h2 className="board-title">{board.name}</h2>
        </div>
        <Badge>{team?.name ?? t("boards.noTeam")}</Badge>
        <div className="row board-actions">
          <Checkbox checked={mine} onChange={({ target }) => setMine(target.checked)}>
            {t("boards.mine")}
          </Checkbox>
          {board.manage && (
            <Button small onClick={() => ask({ kind: "settings" })}>
              {t("boards.edit")}
            </Button>
          )}
        </div>
      </header>
      {shown && <Notice kind="danger" title={word(shown)} />}
      <KanbanBoard
        label={board.name}
        lanes={lanes}
        value={open?.kind === "item" ? String(open.number) : null}
        onChange={(number) => ask({ kind: "item", number: Number(number) })}
        onMove={(number, lane, before) =>
          void move(Number(number), lane as Lane, before === null ? null : Number(before))
        }
      />
      {open?.kind === "settings" && (
        <Drawer className="side" title={t("boards.edit")} onClose={() => ask(null)}>
          <div className="stack">
            <BoardForm
              project={board.project.id}
              teams={board.teams}
              board={board}
              onDone={() => {
                go(null);
                reload();
              }}
            />
            {deleting ? (
              <Question
                title={t("boards.deleteQuestion", { name: board.name })}
                note={t("boards.deleteNote")}
                yes={t("boards.delete")}
                onYes={async () => {
                  setDeleting(false);
                  if (await run(() => deleteBoard(id))) navigate(`/projects/${board.project.id}`);
                }}
                onNo={() => setDeleting(false)}
              />
            ) : (
              <div className="row">
                <Button small variant="danger" onClick={() => setDeleting(true)}>
                  {t("boards.delete")}
                </Button>
              </div>
            )}
          </div>
        </Drawer>
      )}
      {open?.kind === "new" && (
        <Drawer
          className="side"
          title={t("items.newTitle")}
          meta={t(`boards.lane.${open.lane}`)}
          onClose={() => ask(null)}
        >
          <div className="stack">
            {discard}
            <ItemForm
              board={board}
              item={null}
              onUnsaved={(on) => (unsaved.current = on)}
              onSave={async (draft) => {
                await createItem(id, open.lane, draft);
                go(null);
                reload();
              }}
            />
          </div>
        </Drawer>
      )}
      {open?.kind === "item" && (
        <Drawer
          key={open.number}
          className="side"
          title={item?.title ?? `#${open.number}`}
          meta={
            item && (
              <>
                #{item.number}
                <Badge tone={TONES[item.kind]}>{t(`boards.kind.${item.kind}`)}</Badge>
              </>
            )
          }
          onClose={() => ask(null)}
        >
          {item ? (
            <div className="stack">
              {discard}
              <ItemDetails
                board={board}
                item={item}
                me={me}
                onUnsaved={(on) => (unsaved.current = on)}
                onMove={(lane) => void move(item.number, lane, null)}
                onChanged={reload}
                onDelete={async () => {
                  if (await run(() => deleteItem(id, item.number))) go(null);
                  reload();
                }}
              />
            </div>
          ) : (
            <Notice kind="info" title={t("items.gone")} />
          )}
        </Drawer>
      )}
    </>
  );
}

const EMPTY: ItemDraft = { kind: "user_story", title: "", description: "", assignee_id: null };
const draftOf = ({ kind, title, description, assignee_id }: ItemDraft): ItemDraft => ({
  kind,
  title,
  description,
  assignee_id,
});
const isSame = (one: ItemDraft, other: ItemDraft) =>
  one.kind === other.kind &&
  one.title === other.title &&
  one.description === other.description &&
  one.assignee_id === other.assignee_id;

function ItemForm(props: {
  board: OpenBoard;
  /** null for a new one. */
  item: WorkItem | null;
  onUnsaved: (on: boolean) => void;
  /** Gets the version that the user has changed. */
  onSave: (draft: ItemDraft, version: number) => Promise<void>;
}) {
  const { board, item, onUnsaved, onSave } = props;
  const t = useTexts();
  const word = useFailureText();
  const version = item?.version ?? 0;
  const [base, setBase] = useState({ version, draft: item ? draftOf(item) : EMPTY });
  const [draft, setDraft] = useState(base.draft);
  const [saving, setSaving] = useState(false);
  const { failure, run } = useAction();
  const changed = !isSame(draft, base.draft);
  // Somebody else's change appears by itself, but never over text of the user.
  if (item && version > base.version && !changed && !saving) {
    const draft = draftOf(item);
    setBase({ version, draft });
    setDraft(draft);
  }
  const update = (change: Partial<ItemDraft>) => {
    const next = { ...draft, ...change };
    setDraft(next);
    onUnsaved(!isSame(next, base.draft));
  };
  const save = async (event: FormEvent) => {
    event.preventDefault();
    setSaving(true);
    if (await run(() => onSave(draft, base.version))) {
      setBase({ version: base.version + 1, draft });
      onUnsaved(false);
    }
    setSaving(false);
  };
  const own = (path: string) => failure?.issues.find((issue) => issue.path === path)?.message;
  const people = new Map(
    board.teams.flatMap(({ members }) => members.filter(({ active }) => active).map(({ id, name }) => [id, name])),
  );
  const hasLeft = draft.assignee_id !== null && !people.has(draft.assignee_id);

  return (
    <form className="stack" onSubmit={(event) => void save(event)}>
      {failure && failure.code !== "invalid" && <Notice kind="danger" title={word(failure)} />}
      <Field label={t("items.title")} error={own("title")}>
        {(control) => (
          <Input
            {...control}
            required
            autoFocus={!item}
            maxLength={200}
            value={draft.title}
            onChange={({ target }) => update({ title: target.value })}
          />
        )}
      </Field>
      <Field label={t("items.description")} error={own("description")}>
        {(control) => (
          <Textarea
            {...control}
            rows={8}
            maxLength={20000}
            placeholder={t("items.descriptionExample")}
            value={draft.description}
            onChange={({ target }) => update({ description: target.value })}
          />
        )}
      </Field>
      <div className="pair">
        <Field label={t("items.kind")}>
          {(control) => (
            <Select {...control} value={draft.kind} onChange={({ target }) => update({ kind: target.value as Kind })}>
              {KINDS.map((kind) => (
                <option key={kind} value={kind}>
                  {t(`boards.kind.${kind}`)}
                </option>
              ))}
            </Select>
          )}
        </Field>
        <Field label={t("items.assignee")} error={own("assignee_id")}>
          {(control) => (
            <Select
              {...control}
              value={draft.assignee_id ?? ""}
              onChange={({ target }) => update({ assignee_id: target.value || null })}
            >
              <option value="">{t("items.nobody")}</option>
              {[...people].map(([id, name]) => (
                <option key={id} value={id}>
                  {name}
                </option>
              ))}
              {hasLeft && <option value={draft.assignee_id!}>{t("items.left", { name: item?.assignee ?? "" })}</option>}
            </Select>
          )}
        </Field>
      </div>
      {(!item || changed) && (
        <div className="row row--end">
          <Button type="submit" variant="primary" disabled={saving}>
            {item ? t("save") : t("items.create")}
          </Button>
        </div>
      )}
    </form>
  );
}

function ItemDetails(props: {
  board: OpenBoard;
  item: WorkItem;
  me: Me;
  onUnsaved: (on: boolean) => void;
  onMove: (lane: Lane) => void;
  onChanged: () => void;
  onDelete: () => Promise<void>;
}) {
  const { board, item, me, onUnsaved, onMove, onChanged, onDelete } = props;
  const t = useTexts();
  const word = useFailureText();
  const comments = useLoaded(useCallback(() => listComments(board.id, item.number), [board.id, item.number]));
  // Comments of others appear when the board knows of more.
  const { reload: reloadComments } = comments;
  const known = useRef(item.comments);
  useEffect(() => {
    if (known.current !== item.comments) reloadComments();
    known.current = item.comments;
  }, [item.comments, reloadComments]);
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const { failure, run } = useAction();
  // Form and comment are separate, but closing the drawer would lose either.
  const parts = useRef({ form: false, comment: false });
  const note = (part: "form" | "comment", on: boolean) => {
    parts.current[part] = on;
    onUnsaved(parts.current.form || parts.current.comment);
  };
  const send = async (event: FormEvent) => {
    event.preventDefault();
    setSending(true);
    if (await run(() => addComment(board.id, item.number, text))) {
      setText("");
      note("comment", false);
      onChanged();
    }
    setSending(false);
  };
  const shown = failure ?? comments.error;

  return (
    <>
      <Field label={t("items.lane")}>
        {(control) => (
          <Select {...control} value={item.lane} onChange={({ target }) => onMove(target.value as Lane)}>
            {LANES.map((lane) => (
              <option key={lane} value={lane}>
                {t(`boards.lane.${lane}`)}
              </option>
            ))}
          </Select>
        )}
      </Field>
      <ItemForm
        board={board}
        item={item}
        onUnsaved={(on) => note("form", on)}
        onSave={async (draft, version) => {
          await updateItem(board.id, item.number, version, draft);
          onChanged();
        }}
      />
      <section className="stack">
        <h3 className="section-title">{t("items.commentsTitle")}</h3>
        {shown && <Notice kind="danger" title={word(shown)} />}
        {comments.value?.length === 0 && <p className="muted">{t("items.noComments")}</p>}
        {!!comments.value?.length && (
          <CommentList>
            {comments.value.map((comment) => (
              <Comment
                key={comment.id}
                author={comment.author ?? t("items.formerUser")}
                tone={comment.author_id === me.id ? "own" : undefined}
                time={formatDate(comment.created_at)}
                dateTime={comment.created_at}
              >
                <p className="written">{comment.text}</p>
              </Comment>
            ))}
          </CommentList>
        )}
        <form className="stack" onSubmit={(event) => void send(event)}>
          <Field label={t("items.comment")}>
            {(control) => (
              <Textarea
                {...control}
                rows={3}
                maxLength={20000}
                value={text}
                onChange={({ target }) => {
                  setText(target.value);
                  note("comment", target.value.trim() !== "");
                }}
              />
            )}
          </Field>
          <div className="row row--end">
            <Button type="submit" small disabled={sending || text.trim() === ""}>
              {t("items.send")}
            </Button>
          </div>
        </form>
      </section>
      {deleting ? (
        <Question
          title={t("items.deleteQuestion", { title: item.title })}
          note={t("items.deleteNote")}
          yes={t("items.delete")}
          onYes={() => void onDelete()}
          onNo={() => setDeleting(false)}
        />
      ) : (
        <div className="row item-foot">
          <p className="muted">
            {t("items.created", { name: item.author ?? t("items.formerUser"), date: formatDate(item.created_at) })}
          </p>
          <Button small variant="ghost" onClick={() => setDeleting(true)}>
            {t("items.delete")}
          </Button>
        </div>
      )}
    </>
  );
}
