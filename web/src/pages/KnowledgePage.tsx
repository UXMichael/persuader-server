import { Badge, Button, Entry, EntryList, Notice, Panel, PlusIcon } from "@uxmichael/glut";
import { useState } from "react";
import { createTopic, listTopics } from "../api";
import { navigate, useFailureText, useLoaded } from "../hooks";
import { useTexts } from "../i18n";
import { LOOKS } from "../kinds";
import { TopicForm } from "./TopicForm";

const open = (key: string) => navigate(`/knowledge/${key}`);

/** The topics a user may read. Administrators create them. */
export function KnowledgePage({ isAdmin }: { isAdmin: boolean }) {
  const t = useTexts();
  const word = useFailureText();
  const { value, error } = useLoaded(listTopics);
  const [creating, setCreating] = useState(false);

  if (creating) {
    return (
      <Panel kind={LOOKS.knowledge} title={t("knowledge.new")} subtitle={t("knowledge.subtitle")}>
        <TopicForm
          submit={t("knowledge.create")}
          onSave={async (draft, language) => open((await createTopic({ ...draft, language })).key)}
          onCancel={() => setCreating(false)}
        />
      </Panel>
    );
  }
  return (
    <Panel
      kind={LOOKS.knowledge}
      title={t("knowledge.title")}
      subtitle={t("knowledge.subtitle")}
      actions={
        isAdmin && (
          <Button variant="primary" purpose="start" icon={<PlusIcon />} onClick={() => setCreating(true)}>
            {t("knowledge.new")}
          </Button>
        )
      }
    >
      <div className="stack">
        {error && <Notice kind="danger" title={word(error)} />}
        {isAdmin && value?.semantic === false && (
          <Notice kind="info" title={t("knowledge.keywordsOnly")}>
            <p>
              {t("knowledge.keywordsOnlyHint", {
                url: "PERSUADER_SERVER_EMBEDDING_URL",
                model: "PERSUADER_SERVER_EMBEDDING_MODEL",
              })}
            </p>
          </Notice>
        )}
        {value?.topics.length === 0 && (
          <Notice kind="info" title={t("knowledge.none")}>
            <p>{isAdmin ? t("knowledge.noneAdmin") : t("knowledge.noneUser")}</p>
          </Notice>
        )}
        {!!value?.topics.length && (
          <EntryList aria-label={t("knowledge.title")}>
            {value.topics.map((topic) => (
              <Entry
                key={topic.key}
                kind={LOOKS.knowledge}
                title={topic.name}
                meta={<code>{topic.key}</code>}
                badges={
                  <>
                    <Badge outline>{t("knowledge.documents", { count: topic.documents })}</Badge>
                    {isAdmin && <Badge outline>{topic.everyone ? t("knowledge.everyone") : t("knowledge.selected")}</Badge>}
                  </>
                }
                description={topic.description}
                actions={
                  <Button small aria-label={`${t("knowledge.open")}: ${topic.name}`} onClick={() => open(topic.key)}>
                    {t("knowledge.open")}
                  </Button>
                }
              />
            ))}
          </EntryList>
        )}
      </div>
    </Panel>
  );
}
