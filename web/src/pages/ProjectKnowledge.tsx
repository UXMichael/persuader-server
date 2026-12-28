import { Button, Entry, EntryList, Field, Notice, Panel, Typeahead } from "@uxmichael/glut";
import { useCallback } from "react";
import { addProjectTopic, listTopics, removeProjectTopic, type ProjectWithTopics } from "../api";
import { navigate, useAction, useFailureText, useLoaded } from "../hooks";
import { useTexts } from "../i18n";
import { LOOKS } from "../kinds";

/** The topics of a project. Only administrators, who may also delete it, choose them. */
export function ProjectKnowledge({ project, onChanged }: { project: ProjectWithTopics; onChanged: () => void }) {
  const t = useTexts();
  const word = useFailureText();
  const isAdmin = project.can_delete;
  const { value, error } = useLoaded(useCallback(async () => (isAdmin ? listTopics() : null), [isAdmin]));
  const { failure, run } = useAction();
  const change = async (action: () => Promise<unknown>) => {
    await run(action);
    onChanged();
  };
  const others = value?.topics.filter(({ key }) => !project.topics.some((topic) => topic.key === key));
  const shown = failure ?? error;

  return (
    <Panel small kind={LOOKS.knowledge} title={t("knowledge.title")}>
      <div className="stack">
        {shown && <Notice kind="danger" title={word(shown)} />}
        {project.topics.length === 0 && <p className="muted">{t("knowledge.project.none")}</p>}
        {project.topics.length > 0 && (
          <EntryList aria-label={t("knowledge.title")}>
            {project.topics.map(({ key, name }) => (
              <Entry
                key={key}
                kind={LOOKS.knowledge}
                title={name}
                meta={<code>{key}</code>}
                actions={
                  <>
                    <Button
                      small
                      aria-label={`${t("knowledge.open")}: ${name}`}
                      onClick={() => navigate(`/knowledge/${key}`)}
                    >
                      {t("knowledge.open")}
                    </Button>
                    {isAdmin && (
                      <Button
                        small
                        variant="ghost"
                        purpose="remove"
                        aria-label={`${t("knowledge.project.remove")}: ${name}`}
                        onClick={() => void change(() => removeProjectTopic(project.id, key))}
                      >
                        {t("knowledge.project.remove")}
                      </Button>
                    )}
                  </>
                }
              />
            ))}
          </EntryList>
        )}
        {others && (
          <Field label={t("knowledge.project.add")} hint={t("knowledge.project.hint")}>
            {(control) => (
              <Typeahead
                id={control.id}
                describedBy={control["aria-describedby"]}
                options={others.map(({ key, name }) => ({ value: key, label: name, detail: key }))}
                value=""
                onChange={(key) => void change(() => addProjectTopic(project.id, key))}
              />
            )}
          </Field>
        )}
      </div>
    </Panel>
  );
}
