import { Button, Field, Input, Notice, Panel, Segment, Textarea } from "@uxmichael/glut";
import { useState, type FormEvent } from "react";
import { createProfile, updateProfile, type ApiFailure, type Profile } from "../api";
import { asFailure, useFailureText } from "../hooks";
import { useTexts } from "../i18n";
import { TEMPLATES, type Template } from "../templates";

const format = (config: unknown) => JSON.stringify(config, null, 2);

export function ProfileEditor(props: {
  user: string;
  /** null for a new one. */
  profile: Profile | null;
  onDone: () => void;
  onCancel: () => void;
}) {
  const { user, profile, onDone, onCancel } = props;
  const t = useTexts();
  const word = useFailureText();
  const [template, setTemplate] = useState("empty");
  const [name, setName] = useState(profile?.name ?? "");
  const [description, setDescription] = useState(profile?.description ?? "");
  const [config, setConfig] = useState(format(profile?.config ?? {}));
  const [syntax, setSyntax] = useState<string | null>(null);
  const [failure, setFailure] = useState<ApiFailure | null>(null);
  const [saving, setSaving] = useState(false);

  const apply = ({ id, name, description, config }: Template) => {
    setTemplate(id);
    setName(id === "empty" ? "" : t(name));
    setDescription(id === "empty" ? "" : t(description));
    setConfig(format(config));
    setSyntax(null);
    setFailure(null);
  };
  const save = async (event: FormEvent) => {
    event.preventDefault();
    setFailure(null);
    setSyntax(null);
    let parsed: unknown;
    try {
      parsed = JSON.parse(config);
    } catch (error) {
      return setSyntax(t("editor.noJson", { reason: (error as Error).message }));
    }
    const draft = { name, description, config: parsed };
    setSaving(true);
    try {
      await (profile ? updateProfile(profile.id, profile.version, draft) : createProfile(user, draft));
      onDone();
    } catch (error) {
      setFailure(asFailure(error));
      setSaving(false);
    }
  };

  const issues = failure?.issues ?? [];
  const own = (path: string) => issues.find((issue) => issue.path === path)?.message;
  const wrong = issues.filter(({ path }) => path !== "name" && path !== "description");
  const configError =
    syntax ??
    (wrong.length > 0 && (
      <ul className="issues">
        {wrong.map(({ path, message }, index) => (
          <li key={index}>
            {path && <code>{path}</code>} {message}
          </li>
        ))}
      </ul>
    ));

  return (
    <Panel title={profile ? t("editor.edit", { name: profile.name }) : t("profiles.new")} subtitle={t("editor.subtitle")}>
      <form className="stack" onSubmit={(event) => void save(event)}>
        {failure && failure.code !== "invalid" && failure.code !== "name_taken" && (
          <Notice kind="danger" title={word(failure)} />
        )}
        {!profile && (
          <Segment
            label={t("editor.template")}
            options={TEMPLATES.map(({ id, name }) => ({ value: id, label: t(name) }))}
            value={template}
            onChange={(id) => apply(TEMPLATES.find((template) => template.id === id)!)}
          />
        )}
        <Field label={t("editor.name")} error={failure?.code === "name_taken" ? word(failure) : own("name")}>
          {(control) => (
            <Input {...control} required maxLength={80} value={name} onChange={(event) => setName(event.target.value)} />
          )}
        </Field>
        <Field label={t("editor.description")} error={own("description")}>
          {(control) => (
            <Input
              {...control}
              maxLength={500}
              value={description}
              onChange={(event) => setDescription(event.target.value)}
            />
          )}
        </Field>
        <Field label={t("editor.config")} hint={t("editor.configHint")} error={configError || undefined}>
          {(control) => (
            <Textarea
              {...control}
              code
              rows={18}
              spellCheck={false}
              value={config}
              onChange={(event) => setConfig(event.target.value)}
            />
          )}
        </Field>
        <div className="row row--end">
          <Button onClick={onCancel}>{t("cancel")}</Button>
          <Button type="submit" variant="primary" disabled={saving}>
            {t("editor.save")}
          </Button>
        </div>
      </form>
    </Panel>
  );
}
