import { Badge, Button, Checkbox, CodeBlock, Disclosure, Entry, EntryList, Notice, Panel, Segment } from "@uxmichael/glut";
import { useCallback, useState, type ReactNode } from "react";
import {
  createExtension,
  deleteExtension,
  listExtensions,
  listTeams,
  offerExtension,
  replaceExtension,
  type Extension,
  type ExtensionFile,
  type Named,
} from "../api";
import { FileButton, LOADING, toBase64, visible } from "../files";
import { useAction, useFailureText, useLoaded } from "../hooks";
import { formatBytes, formatDate, useTexts } from "../i18n";
import { LOOKS } from "../kinds";
import { Question } from "../Question";

/** Of all files together, as the server allows it. */
const MAX_BYTES = 20 * 1024 * 1024;
/** What systems and tools leave in a folder. */
const LEFT_OUT = [".git", ".DS_Store", "Thumbs.db"];
/** The files with their paths in the chosen folder. */
async function filesOf(chosen: File[]): Promise<ExtensionFile[]> {
  const files: ExtensionFile[] = [];
  for (const file of chosen) files.push({ path: pathOf(file), content: await toBase64(file) });
  return files;
}
// `webkitRelativePath` starts with the name of the folder.
const pathOf = (file: File) => file.webkitRelativePath.split("/").slice(1).join("/") || file.name;
const belongs = (file: File) => !pathOf(file).split("/").some((part) => LEFT_OUT.includes(part));

/** The extensions a user may get. Administrators upload them and choose for whom they are. */
export function ExtensionsPage({ isAdmin }: { isAdmin: boolean }) {
  const t = useTexts();
  const word = useFailureText();
  const load = useCallback(async () => {
    const [extensions, teams] = await Promise.all([listExtensions(), isAdmin ? listTeams() : []]);
    return { extensions, teams };
  }, [isAdmin]);
  const { value, error, reload } = useLoaded(load);
  const { failure, run } = useAction();
  /** Which button is at work, see the callers of `change`. */
  const [doing, setDoing] = useState<string | null>(null);
  const busy = doing !== null;
  const [tooLarge, setTooLarge] = useState(false);

  const change = async (key: string, action: () => Promise<unknown>) => {
    setDoing(key);
    setTooLarge(false);
    const done = await run(action);
    setDoing(null);
    reload();
    return done;
  };
  const upload = (key: string, chosen: File[], send: (files: ExtensionFile[]) => Promise<unknown>) => {
    const files = chosen.filter(belongs);
    if (files.reduce((sum, file) => sum + file.size, 0) > MAX_BYTES) return setTooLarge(true);
    void change(key, async () => send(await filesOf(files)));
  };
  const shown = failure ?? error;
  const extensions = value?.extensions ?? [];

  return (
    <Panel
      kind={LOOKS.extension}
      title={t("extensions.title")}
      subtitle={t("extensions.subtitle")}
      actions={
        isAdmin && (
          <FileButton
            folder
            primary
            label={t("extensions.add")}
            disabled={busy}
            uploading={doing === "add"}
            onChoose={(files) => upload("add", files, createExtension)}
          />
        )
      }
    >
      <div className="stack">
        {shown && (
          <Notice kind="danger" title={word(shown)}>
            {shown.issues.length > 0 && (
              <ul className="issues">
                {shown.issues.map((issue, index) => (
                  <li key={index}>{visible(issue.message)}</li>
                ))}
              </ul>
            )}
          </Notice>
        )}
        {tooLarge && <Notice kind="danger" title={t("extensions.tooLarge")} />}
        {value && extensions.length === 0 && (
          <Notice kind="info" title={t("extensions.none")}>
            <p>{isAdmin ? t("extensions.noneAdmin") : t("extensions.noneUser")}</p>
          </Notice>
        )}
        {extensions.length > 0 && (
          <EntryList aria-label={t("extensions.title")}>
            {extensions.map((extension) => (
              <Offered
                key={extension.name}
                extension={extension}
                teams={value?.teams ?? []}
                isAdmin={isAdmin}
                busy={busy}
                uploading={doing === `replace ${extension.name}`}
                saving={doing === `offer ${extension.name}`}
                onReplace={(files) =>
                  upload(`replace ${extension.name}`, files, (files) => replaceExtension(extension.name, extension.version, files))
                }
                onOffer={(everyone, teams) =>
                  change(`offer ${extension.name}`, () => offerExtension(extension.name, extension.version, everyone, teams))
                }
                onDelete={() => void change(`delete ${extension.name}`, () => deleteExtension(extension.name))}
              />
            ))}
          </EntryList>
        )}
      </div>
    </Panel>
  );
}

function Offered(props: {
  extension: Extension;
  teams: Named[];
  isAdmin: boolean;
  busy: boolean;
  uploading: boolean;
  saving: boolean;
  onReplace: (files: File[]) => void;
  onOffer: (everyone: boolean, teams: string[]) => Promise<boolean>;
  onDelete: () => void;
}) {
  const { extension, teams, isAdmin, busy, uploading, saving, onReplace, onOffer, onDelete } = props;
  const { name, contents, everyone } = extension;
  const t = useTexts();
  const [deleting, setDeleting] = useState(false);
  const reach = everyone
    ? t("extensions.everyone")
    : extension.teams.length > 0
      ? t("extensions.teams", { count: extension.teams.length })
      : t("extensions.nobody");
  return (
    <Entry
      kind={LOOKS.extension}
      title={name}
      meta={visible(contents.version)}
      badges={isAdmin && (
          <Badge {...(everyone || extension.teams.length > 0 ? { outline: true } : { state: "incomplete" })}>{reach}</Badge>
        )}
      description={visible(contents.description)}
      actions={
        isAdmin && (
          <>
            <FileButton
              folder
              label={t("extensions.replace")}
              name={t("extensions.replaceNamed", { name })}
              disabled={busy}
              uploading={uploading}
              onChoose={onReplace}
            />
            <Button
              small
              variant="ghost"
              purpose="remove"
              aria-label={t("extensions.deleteNamed", { name })}
              disabled={busy}
              onClick={() => setDeleting(true)}
            >
              {t("extensions.delete")}
            </Button>
          </>
        )
      }
    >
      <div className="stack">
        {deleting && (
          <Question
            title={t("extensions.deleteQuestion", { name })}
            note={t("extensions.deleteNote")}
            yes={t("extensions.delete")}
            onYes={() => {
              setDeleting(false);
              onDelete();
            }}
            onNo={() => setDeleting(false)}
          />
        )}
        {isAdmin && (
          <Disclosure summary={t("extensions.audience.title")}>
            <Audience
              key={extension.version}
              extension={extension}
              teams={teams}
              busy={busy}
              saving={saving}
              onOffer={onOffer}
            />
          </Disclosure>
        )}
        <Disclosure summary={t("extensions.contents.title")}>
          <Contents extension={extension} />
        </Disclosure>
      </div>
    </Entry>
  );
}

function Audience(props: {
  extension: Extension;
  teams: Named[];
  busy: boolean;
  saving: boolean;
  onOffer: (everyone: boolean, teams: string[]) => Promise<boolean>;
}) {
  const { extension, teams, busy, saving, onOffer } = props;
  const t = useTexts();
  const [everyone, setEveryone] = useState(extension.everyone);
  const [chosen, setChosen] = useState(extension.teams);
  const same = everyone === extension.everyone && [...chosen].sort().join() === [...extension.teams].sort().join();
  return (
    <div className="stack">
      <Segment
        label={t("extensions.audience.title")}
        options={[
          { value: "teams", label: t("extensions.audience.teams") },
          { value: "everyone", label: t("extensions.everyone") },
        ]}
        value={everyone ? "everyone" : "teams"}
        onChange={(value) => setEveryone(value === "everyone")}
      />
      {!everyone &&
        (teams.length === 0 ? (
          <p className="muted">{t("extensions.audience.noTeams")}</p>
        ) : (
          <fieldset className="choices">
            <legend>{t("extensions.audience.legend")}</legend>
            {teams.map(({ id, name }) => (
              <Checkbox
                key={id}
                checked={chosen.includes(id)}
                onChange={(event) =>
                  setChosen(event.target.checked ? [...chosen, id] : chosen.filter((team) => team !== id))
                }
              >
                {name}
              </Checkbox>
            ))}
          </fieldset>
        ))}
      <div className="row">
        <Button
          small
          variant="primary"
          {...(saving ? LOADING : { disabled: busy || same })}
          onClick={() => void onOffer(everyone, chosen)}
        >
          {saving ? t("saving") : t("save")}
        </Button>
      </div>
    </div>
  );
}

/** Everything that has an effect in the tools, as they show it before the user allows it. */
function Contents({ extension }: { extension: Extension }) {
  const t = useTexts();
  const { contents } = extension;
  const { mcp_servers: servers, profiles, hooks } = contents;
  const list = (names: string[]) => names.map(visible).join(", ");
  const parts: [string, ReactNode][] = [
    [t("extensions.contents.needs"), visible(contents.requires)],
    [t("extensions.contents.servers"), definitions(servers)],
    [t("extensions.contents.beforeTool"), definitions(hooks.before_tool)],
    [t("extensions.contents.afterTool"), definitions(hooks.after_tool)],
    [t("extensions.contents.commands"), list(contents.commands.map((command) => `/${command}`))],
    [t("extensions.contents.skills"), list(contents.skills)],
    [t("extensions.contents.profiles"), definitions(profiles)],
    [t("extensions.contents.prompts"), list(contents.prompts)],
    [t("extensions.contents.unknown"), list(contents.unknown)],
    [t("extensions.contents.files"), `${formatBytes(extension.bytes)}, ${formatDate(extension.updated_at)}`],
  ];
  return (
    <dl className="contents">
      {parts.map(
        ([name, value]) =>
          value && (
            <div key={name}>
              <dt>{name}</dt>
              <dd>{value}</dd>
            </div>
          ),
      )}
    </dl>
  );
}

const definitions = (values: object) =>
  Object.keys(values).length > 0 && (
    <CodeBlock wrap tabIndex={0}>
      {JSON.stringify(values, null, 2).split("\n").map(visible).join("\n")}
    </CodeBlock>
  );
