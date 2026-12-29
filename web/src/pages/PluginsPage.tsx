import { Badge, Button, Disclosure, Entry, EntryList, Field, Notice, Panel, Textarea } from "@uxmichael/glut";
import { useState, type FormEvent } from "react";
import { createPlugin, deletePlugin, listPlugins, replacePlugin, updatePlugin, type Plugin } from "../api";
import { FileButton, toBase64, visible } from "../files";
import { useAction, useFailureText, useLoaded } from "../hooks";
import { formatBytes, formatDate, useTexts, type Key } from "../i18n";
import { LOOKS } from "../kinds";
import { Question } from "../Question";

/** As the server allows it. */
const MAX_BYTES = 20 * 1024 * 1024;
const EVENTS: Record<string, Key> = {
  "save-item": "plugins.event.save-item",
  "move-item": "plugins.event.move-item",
  "save-profile": "plugins.event.save-profile",
};

/** Administrators upload the plugins of the server and turn them on. */
export function PluginsPage() {
  const t = useTexts();
  const word = useFailureText();
  const { value: plugins, error, reload } = useLoaded(listPlugins);
  const { failure, run } = useAction();
  const [busy, setBusy] = useState(false);
  const [tooLarge, setTooLarge] = useState(false);

  const change = async (action: () => Promise<unknown>) => {
    setBusy(true);
    setTooLarge(false);
    await run(action);
    setBusy(false);
    reload();
  };
  const upload = ([file]: File[], send: (component: string) => Promise<unknown>) => {
    if (!file) return;
    if (file.size > MAX_BYTES) return setTooLarge(true);
    void change(async () => send(await toBase64(file)));
  };
  const shown = failure ?? error;

  return (
    <Panel
      kind={LOOKS.plugin}
      title={t("plugins.title")}
      subtitle={t("plugins.subtitle")}
      actions={
        <FileButton
          primary
          accept=".wasm"
          label={t("plugins.add")}
          disabled={busy}
          onChoose={(files) => upload(files, createPlugin)}
        />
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
        {tooLarge && <Notice kind="danger" title={t("plugins.tooLarge")} />}
        {plugins?.length === 0 && (
          <Notice kind="info" title={t("plugins.none")}>
            <p>{t("plugins.noneHint")}</p>
          </Notice>
        )}
        {plugins && plugins.length > 0 && (
          <EntryList aria-label={t("plugins.title")}>
            {plugins.map((plugin) => (
              <Installed
                key={plugin.name}
                plugin={plugin}
                busy={busy}
                onReplace={(files) => upload(files, (file) => replacePlugin(plugin.name, plugin.version, file))}
                onChange={(active, settings) =>
                  void change(() => updatePlugin(plugin.name, plugin.version, active, settings))
                }
                onDelete={() => void change(() => deletePlugin(plugin.name))}
              />
            ))}
          </EntryList>
        )}
      </div>
    </Panel>
  );
}

function Installed(props: {
  plugin: Plugin;
  busy: boolean;
  onReplace: (files: File[]) => void;
  onChange: (active: boolean, settings: object) => void;
  onDelete: () => void;
}) {
  const { plugin, busy, onReplace, onChange, onDelete } = props;
  const { name, about, active } = plugin;
  const t = useTexts();
  const [deleting, setDeleting] = useState(false);
  const events = about.events.map((event) => (EVENTS[event] ? t(EVENTS[event]) : visible(event)));
  const parts = [
    [t("plugins.checks"), events.join(", ")],
    [t("plugins.file"), `${formatBytes(plugin.bytes)}, ${formatDate(plugin.updated_at)}`],
    [t("plugins.fingerprint"), plugin.fingerprint],
  ];
  return (
    <Entry
      kind={LOOKS.plugin}
      title={name}
      meta={visible(about.version)}
      badges={<Badge tone={active ? "ok" : undefined}>{active ? t("plugins.on") : t("plugins.off")}</Badge>}
      description={visible(about.summary)}
      actions={
        <>
          <Button
            small
            variant={active ? undefined : "primary"}
            purpose={active ? "remove" : "start"}
            aria-label={active ? t("plugins.turnOffNamed", { name }) : t("plugins.turnOnNamed", { name })}
            disabled={busy}
            onClick={() => onChange(!active, plugin.settings)}
          >
            {active ? t("plugins.turnOff") : t("plugins.turnOn")}
          </Button>
          <FileButton
            accept=".wasm"
            label={t("plugins.replace")}
            name={t("plugins.replaceNamed", { name })}
            disabled={busy}
            onChoose={onReplace}
          />
          <Button
            small
            variant="ghost"
            purpose="remove"
            aria-label={t("plugins.deleteNamed", { name })}
            disabled={busy}
            onClick={() => setDeleting(true)}
          >
            {t("plugins.delete")}
          </Button>
        </>
      }
    >
      <div className="stack">
        {deleting && (
          <Question
            title={t("plugins.deleteQuestion", { name })}
            note={t("plugins.deleteNote")}
            yes={t("plugins.delete")}
            onYes={() => {
              setDeleting(false);
              onDelete();
            }}
            onNo={() => setDeleting(false)}
          />
        )}
        <Disclosure summary={t("plugins.settings")}>
          <Settings key={plugin.version} plugin={plugin} busy={busy} onSave={(settings) => onChange(active, settings)} />
        </Disclosure>
        <Disclosure summary={t("plugins.details")}>
          <dl className="contents">
            {parts.map(([part, value]) => (
              <div key={part}>
                <dt>{part}</dt>
                <dd>{value}</dd>
              </div>
            ))}
          </dl>
        </Disclosure>
      </div>
    </Entry>
  );
}

/** undefined when the text is no JSON object. */
function parseObject(text: string): object | undefined {
  try {
    const value: unknown = JSON.parse(text);
    return typeof value === "object" && value !== null && !Array.isArray(value) ? value : undefined;
  } catch {
    return undefined;
  }
}

function Settings(props: { plugin: Plugin; busy: boolean; onSave: (settings: object) => void }) {
  const { plugin, busy, onSave } = props;
  const t = useTexts();
  const saved = JSON.stringify(plugin.settings, null, 2);
  const [text, setText] = useState(saved);
  const [wrong, setWrong] = useState(false);
  const save = (event: FormEvent) => {
    event.preventDefault();
    const settings = parseObject(text);
    setWrong(!settings);
    if (settings) onSave(settings);
  };
  return (
    <form className="stack" onSubmit={save}>
      <Field
        label={t("plugins.settings")}
        hint={t("plugins.settingsHint")}
        error={wrong ? t("plugins.noObject") : undefined}
      >
        {(control) => (
          <Textarea
            {...control}
            code
            rows={6}
            spellCheck={false}
            value={text}
            onChange={(event) => setText(event.target.value)}
          />
        )}
      </Field>
      <div className="row">
        <Button small type="submit" variant="primary" disabled={busy || text === saved}>
          {t("save")}
        </Button>
      </div>
    </form>
  );
}
