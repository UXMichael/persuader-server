import { Badge, Button, Checkbox, CodeBlock, Disclosure, Entry, EntryList, Notice, Panel, Segment } from "@uxmichael/glut";
import { useCallback, useRef, useState, type ReactNode } from "react";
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
import { useAction, useFailureText, useLoaded } from "../hooks";
import { formatBytes, formatDate, useTexts } from "../i18n";
import { Question } from "../Question";

/** Of all files together, as the server allows it. */
const MAX_BYTES = 20 * 1024 * 1024;
/** What systems and tools leave in a folder. */
const LEFT_OUT = [".git", ".DS_Store", "Thumbs.db"];
/** React does not know this attribute: the user chooses a folder instead of files. */
const FOLDER = { webkitdirectory: "" };

/** Shows characters that hide something or change the direction of the text: the values come from others. */
const visible = (text: string) =>
  text.replace(
    /[\u0000-\u0009\u000b-\u001f\u007f-\u009f\u00ad\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g,
    (char) => `\\u${char.charCodeAt(0).toString(16).padStart(4, "0")}`,
  );

const toBase64 = (file: File) =>
  new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    // data:<type>;base64,<content>
    reader.onload = () => resolve((reader.result as string).split(",")[1] ?? "");
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });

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
  const [busy, setBusy] = useState(false);
  const [tooLarge, setTooLarge] = useState(false);

  const change = async (action: () => Promise<unknown>) => {
    setBusy(true);
    setTooLarge(false);
    const done = await run(action);
    setBusy(false);
    reload();
    return done;
  };
  const upload = (chosen: File[], send: (files: ExtensionFile[]) => Promise<unknown>) => {
    const files = chosen.filter(belongs);
    if (files.reduce((sum, file) => sum + file.size, 0) > MAX_BYTES) return setTooLarge(true);
    void change(async () => send(await filesOf(files)));
  };
  const shown = failure ?? error;
  const extensions = value?.extensions ?? [];

  return (
    <Panel
      title={t("extensions.title")}
      subtitle={t("extensions.subtitle")}
      actions={
        isAdmin && (
          <FolderButton
            primary
            label={t("extensions.add")}
            disabled={busy}
            onChoose={(files) => upload(files, createExtension)}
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
                onReplace={(files) =>
                  upload(files, (files) => replaceExtension(extension.name, extension.version, files))
                }
                onOffer={(everyone, teams) =>
                  change(() => offerExtension(extension.name, extension.version, everyone, teams))
                }
                onDelete={() => void change(() => deleteExtension(extension.name))}
              />
            ))}
          </EntryList>
        )}
      </div>
    </Panel>
  );
}

function FolderButton(props: {
  label: string;
  name?: string;
  primary?: boolean;
  disabled: boolean;
  onChoose: (files: File[]) => void;
}) {
  const { label, name = label, primary, disabled, onChoose } = props;
  const input = useRef<HTMLInputElement>(null);
  return (
    <>
      <input
        ref={input}
        type="file"
        multiple
        hidden
        {...FOLDER}
        aria-label={name}
        onChange={(event) => {
          const chosen = [...(event.target.files ?? [])];
          // The same folder can be chosen again.
          event.target.value = "";
          if (chosen.length > 0) onChoose(chosen);
        }}
      />
      <Button
        small={!primary}
        variant={primary ? "primary" : undefined}
        aria-label={name}
        disabled={disabled}
        onClick={() => input.current?.click()}
      >
        {label}
      </Button>
    </>
  );
}

function Offered(props: {
  extension: Extension;
  teams: Named[];
  isAdmin: boolean;
  busy: boolean;
  onReplace: (files: File[]) => void;
  onOffer: (everyone: boolean, teams: string[]) => Promise<boolean>;
  onDelete: () => void;
}) {
  const { extension, teams, isAdmin, busy, onReplace, onOffer, onDelete } = props;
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
      title={name}
      meta={visible(contents.version)}
      badges={isAdmin && <Badge tone={everyone || extension.teams.length > 0 ? undefined : "warn"}>{reach}</Badge>}
      description={visible(contents.description)}
      actions={
        isAdmin && (
          <>
            <FolderButton
              label={t("extensions.replace")}
              name={t("extensions.replaceNamed", { name })}
              disabled={busy}
              onChoose={onReplace}
            />
            <Button
              small
              variant="ghost"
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
            <Audience key={extension.version} extension={extension} teams={teams} busy={busy} onOffer={onOffer} />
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
  onOffer: (everyone: boolean, teams: string[]) => Promise<boolean>;
}) {
  const { extension, teams, busy, onOffer } = props;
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
        <Button small variant="primary" disabled={busy || same} onClick={() => void onOffer(everyone, chosen)}>
          {t("save")}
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
