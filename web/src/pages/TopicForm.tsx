import { Button, Field, Input, Notice, Segment, Select } from "@uxmichael/glut";
import { useState, type FormEvent } from "react";
import type { ApiFailure, Topic, TopicDraft, TopicLanguage } from "../api";
import { LOADING } from "../files";
import { asFailure, useFailureText } from "../hooks";
import { language as interfaceLanguage, useTexts } from "../i18n";

const LANGUAGES: TopicLanguage[] = ["german", "english", "other"];

/** Name, description and readers of a topic; for a new one also its language. */
export function TopicForm(props: {
  topic?: Topic;
  submit: string;
  onSave: (draft: TopicDraft, language: TopicLanguage) => Promise<void>;
  onCancel?: () => void;
}) {
  const { topic, submit, onSave, onCancel } = props;
  const t = useTexts();
  const word = useFailureText();
  const [name, setName] = useState(topic?.name ?? "");
  const [description, setDescription] = useState(topic?.description ?? "");
  const [everyone, setEveryone] = useState(topic?.everyone ?? false);
  const [language, setLanguage] = useState<TopicLanguage>(interfaceLanguage() === "de" ? "german" : "english");
  const [failure, setFailure] = useState<ApiFailure | null>(null);
  const [state, setState] = useState<"open" | "saving" | "saved">("open");

  const save = async (event: FormEvent) => {
    event.preventDefault();
    setFailure(null);
    setState("saving");
    try {
      await onSave({ name, description, everyone }, language);
      setState("saved");
    } catch (error) {
      setFailure(asFailure(error));
      setState("open");
    }
  };
  const own = (path: string) => failure?.issues.find((issue) => issue.path === path)?.message;
  const taken = failure?.code === "name_taken";

  return (
    <form className="stack" onSubmit={(event) => void save(event)} onChange={() => setState("open")}>
      {failure && !taken && failure.code !== "invalid" && <Notice kind="danger" title={word(failure)} />}
      {topic && state === "saved" && <Notice kind="ok" title={t("knowledge.form.saved")} />}
      <Field label={t("knowledge.form.name")} error={taken ? word(failure) : own("name")}>
        {(control) => (
          <Input {...control} required maxLength={80} value={name} onChange={(event) => setName(event.target.value)} />
        )}
      </Field>
      <Field
        label={t("knowledge.form.description")}
        hint={t("knowledge.form.descriptionHint")}
        error={own("description")}
      >
        {(control) => (
          <Input
            {...control}
            maxLength={500}
            value={description}
            onChange={(event) => setDescription(event.target.value)}
          />
        )}
      </Field>
      {topic ? (
        <Field label={t("knowledge.form.key")} hint={t("knowledge.form.keyHint")}>
          {(control) => <Input {...control} code readOnly value={topic.key} />}
        </Field>
      ) : (
        <Field label={t("knowledge.form.language")} hint={t("knowledge.form.languageHint")}>
          {(control) => (
            <Select {...control} value={language} onChange={(event) => setLanguage(event.target.value as TopicLanguage)}>
              {LANGUAGES.map((language) => (
                <option key={language} value={language}>
                  {t(`knowledge.form.${language}`)}
                </option>
              ))}
            </Select>
          )}
        </Field>
      )}
      <div className="g-field">
        <span aria-hidden>{t("knowledge.form.access")}</span>
        <Segment
          label={t("knowledge.form.access")}
          options={[
            { value: "selected", label: t("knowledge.selected") },
            { value: "everyone", label: t("knowledge.everyone") },
          ]}
          value={everyone ? "everyone" : "selected"}
          onChange={(value) => {
            setEveryone(value === "everyone");
            setState("open");
          }}
        />
      </div>
      <div className="row row--end">
        {onCancel && <Button onClick={onCancel}>{t("cancel")}</Button>}
        <Button type="submit" variant="primary" {...(state === "saving" && LOADING)}>
          {state === "saving" ? t("saving") : submit}
        </Button>
      </div>
    </form>
  );
}
