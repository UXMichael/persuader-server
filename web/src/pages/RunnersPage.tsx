import {
  Badge,
  Button,
  Checkbox,
  CodeBlock,
  CopyButton,
  Drawer,
  Entry,
  EntryList,
  Field,
  Input,
  Notice,
  Panel,
  PlusIcon,
} from "@uxmichael/glut";
import { useEffect, useState, type FormEvent } from "react";
import {
  chosenServer,
  createRunner,
  deleteRunner,
  isDesktop,
  listRunners,
  newRunnerKey,
  updateRunner,
  type Named,
  type Runner,
} from "../api";
import { LOADING } from "../files";
import { useAction, useFailureText, useLoaded } from "../hooks";
import { formatDate, useTexts } from "../i18n";
import { LOOKS } from "../kinds";
import { Question } from "../Question";

/** A runner asks for work every few seconds, but the server does not tell when one comes or goes. */
const REFRESH = 15_000;

/** Administrators create the programs that run workflows, and release them for projects. */
export function RunnersPage() {
  const t = useTexts();
  const word = useFailureText();
  const { value, error, reload } = useLoaded(listRunners);
  const { failure, run } = useAction();
  const [editing, setEditing] = useState<Runner | "new" | null>(null);
  const [created, setCreated] = useState<{ name: string; secret: string } | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    const timer = setInterval(() => document.visibilityState === "visible" && reload(), REFRESH);
    return () => clearInterval(timer);
  }, [reload]);
  const change = async (action: () => Promise<unknown>) => {
    setBusy(true);
    await run(action);
    setBusy(false);
    reload();
  };
  const shown = failure ?? error;
  return (
    <Panel
      kind={LOOKS.runner}
      title={t("runners.title")}
      subtitle={t("runners.subtitle")}
      actions={
        <Button variant="primary" purpose="start" icon={<PlusIcon />} onClick={() => setEditing("new")}>
          {t("runners.new")}
        </Button>
      }
    >
      <div className="stack">
        {shown && <Notice kind="danger" title={word(shown)} />}
        {created && <NewKey {...created} onClose={() => setCreated(null)} />}
        {value?.runners.length === 0 && (
          <Notice kind="info" title={t("runners.none")}>
            <p>{t("runners.noneHint")}</p>
          </Notice>
        )}
        {!!value?.runners.length && (
          <EntryList aria-label={t("runners.title")}>
            {value.runners.map((runner) => (
              <Installed
                key={runner.id}
                runner={runner}
                projects={value.projects.filter(({ id }) => runner.projects.includes(id))}
                busy={busy}
                onEdit={() => setEditing(runner)}
                onBlock={(blocked) => void change(() => updateRunner({ ...runner, blocked }))}
                onKey={() =>
                  void change(async () => setCreated({ name: runner.name, secret: (await newRunnerKey(runner.id)).key }))
                }
                onDelete={() => void change(() => deleteRunner(runner.id))}
              />
            ))}
          </EntryList>
        )}
      </div>
      {editing && value && (
        <Drawer
          key={editing === "new" ? "new" : editing.id}
          className="p-side"
          title={editing === "new" ? t("runners.new") : editing.name}
          onClose={() => setEditing(null)}
        >
          <RunnerForm
            runner={editing === "new" ? null : editing}
            projects={value.projects}
            onSaved={(created) => {
              if (created) setCreated(created);
              setEditing(null);
              reload();
            }}
          />
        </Drawer>
      )}
    </Panel>
  );
}

function Installed(props: {
  runner: Runner;
  projects: Named[];
  busy: boolean;
  onEdit: () => void;
  onBlock: (blocked: boolean) => void;
  onKey: () => void;
  onDelete: () => void;
}) {
  const { runner, projects, busy, onEdit, onBlock, onKey, onDelete } = props;
  const { name, blocked, online, version, seen_at } = runner;
  const t = useTexts();
  const [asking, setAsking] = useState<"key" | "delete" | null>(null);
  const named = (action: string) => `${action}: ${name}`;
  return (
    <Entry
      kind={LOOKS.runner}
      title={name}
      meta={version}
      badges={
        blocked ? (
          <Badge state="failed">{t("runners.blocked")}</Badge>
        ) : (
          <Badge state={online ? "done" : "paused"}>{t(online ? "runners.online" : "runners.offline")}</Badge>
        )
      }
      description={[
        projects.length > 0 ? projects.map(({ name }) => name).join(", ") : t("runners.noProjects"),
        ...(online && !blocked ? [] : [seen_at ? t("runners.seen", { date: formatDate(seen_at) }) : t("runners.neverSeen")]),
      ].join(" · ")}
      actions={
        <>
          <Button
            small
            variant="ghost"
            purpose="remove"
            disabled={busy}
            aria-label={named(t("runners.delete"))}
            onClick={() => setAsking("delete")}
          >
            {t("runners.delete")}
          </Button>
          <Button
            small
            disabled={busy}
            aria-label={named(t(blocked ? "runners.unblock" : "runners.block"))}
            onClick={() => onBlock(!blocked)}
          >
            {t(blocked ? "runners.unblock" : "runners.block")}
          </Button>
          <Button small disabled={busy} aria-label={named(t("runners.newKey"))} onClick={() => setAsking("key")}>
            {t("runners.newKey")}
          </Button>
          <Button small disabled={busy} aria-label={named(t("runners.edit"))} onClick={onEdit}>
            {t("runners.edit")}
          </Button>
        </>
      }
    >
      {asking && (
        <Question
          key={asking}
          title={t(asking === "key" ? "runners.keyQuestion" : "runners.deleteQuestion", { name })}
          note={t(asking === "key" ? "runners.keyNote" : "runners.deleteNote")}
          yes={t(asking === "key" ? "runners.newKey" : "runners.delete")}
          onYes={() => {
            setAsking(null);
            (asking === "key" ? onKey : onDelete)();
          }}
          onNo={() => setAsking(null)}
        />
      )}
    </Entry>
  );
}

/** The server keeps only a hash of the key, so this is the only time that anybody sees it. */
function NewKey({ name, secret, onClose }: { name: string; secret: string; onClose: () => void }) {
  const t = useTexts();
  // The desktop app knows the server under an address of its own, which is not in the window's.
  const server = isDesktop ? chosenServer() : window.location.origin;
  const file = `PERSUADER_RUNNER_SERVER=${server}\nPERSUADER_RUNNER_KEY=${secret}`;
  return (
    <Notice kind="warn" title={t("runners.key", { name })}>
      <div className="stack">
        <p>{t("runners.keyHint")}</p>
        <CodeBlock wrap tabIndex={0} aria-label="runner.env">
          {file}
        </CodeBlock>
        <div className="row">
          <CopyButton small variant="primary" text={file} copied={t("runners.copied")} failed={t("runners.copyFailed")}>
            {t("runners.copy")}
          </CopyButton>
          <Button small onClick={onClose}>
            {t("runners.keySaved")}
          </Button>
        </div>
      </div>
    </Notice>
  );
}

function RunnerForm(props: {
  /** null for a new one. */
  runner: Runner | null;
  projects: Named[];
  /** With the key of a new one. */
  onSaved: (created?: { name: string; secret: string }) => void;
}) {
  const { runner, projects, onSaved } = props;
  const t = useTexts();
  const word = useFailureText();
  const [name, setName] = useState(runner?.name ?? "");
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set(runner?.projects));
  const [saving, setSaving] = useState(false);
  const { failure, run } = useAction();
  const save = async (event: FormEvent) => {
    event.preventDefault();
    setSaving(true);
    const isSaved = await run(async () => {
      if (runner) {
        await updateRunner({ ...runner, name, projects: [...chosen] });
        onSaved();
      } else {
        onSaved({ name, secret: (await createRunner(name, [...chosen])).key });
      }
    });
    if (!isSaved) setSaving(false);
  };
  const toggle = (id: string, on: boolean) => {
    const next = new Set(chosen);
    if (on) next.add(id);
    else next.delete(id);
    setChosen(next);
  };
  const isTaken = failure?.code === "name_taken";
  return (
    <form className="stack" onSubmit={(event) => void save(event)}>
      {failure && !isTaken && <Notice kind="danger" title={word(failure)} />}
      <Field label={t("runners.name")} hint={t("runners.nameHint")} error={isTaken ? word(failure) : undefined}>
        {(control) => (
          <Input {...control} required maxLength={80} value={name} onChange={({ target }) => setName(target.value)} />
        )}
      </Field>
      <fieldset className="choices">
        <legend>{t("runners.projects")}</legend>
        <p className="muted">{t("runners.projectsHint")}</p>
        {projects.length === 0 && <p>{t("runners.noneToChoose")}</p>}
        {projects.map((project) => (
          <Checkbox
            key={project.id}
            checked={chosen.has(project.id)}
            onChange={({ target }) => toggle(project.id, target.checked)}
          >
            {project.name}
          </Checkbox>
        ))}
      </fieldset>
      <div className="row row--end">
        <Button type="submit" variant="primary" {...(saving && LOADING)}>
          {saving ? t("saving") : t("save")}
        </Button>
      </div>
    </form>
  );
}
