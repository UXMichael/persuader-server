import { Approval, Button, Notice, Panel, TabPanel, Tabs } from "@uxmichael/glut";
import { useCallback, useState } from "react";
import { deleteTopic, listTopics, updateTopic, ApiFailure } from "../api";
import { BackLink } from "../BackLink";
import { asFailure, navigate, useFailureText, useLoaded } from "../hooks";
import { useTexts } from "../i18n";
import { LOOKS } from "../kinds";
import { TopicDocuments } from "./TopicDocuments";
import { TopicForm } from "./TopicForm";
import { TopicMembers } from "./TopicMembers";
import { TopicSearch } from "./TopicSearch";

type Tab = "documents" | "search" | "members" | "settings";

/** One topic: its documents, a search to try it, and for administrators who may use it. */
export function TopicPage({ topicKey, isAdmin }: { topicKey: string; isAdmin: boolean }) {
  const t = useTexts();
  const word = useFailureText();
  const load = useCallback(async () => {
    const { semantic, topics } = await listTopics();
    const topic = topics.find(({ key }) => key === topicKey);
    if (!topic) throw new ApiFailure("not_found", topicKey);
    return { semantic, topic };
  }, [topicKey]);
  const { value, error, reload } = useLoaded(load);
  const [tab, setTab] = useState<Tab>("documents");
  const [deleting, setDeleting] = useState(false);
  const [failure, setFailure] = useState<ApiFailure | null>(null);

  const back = <BackLink to="/knowledge">{t("knowledge.back")}</BackLink>;
  const shown = failure ?? error;
  if (!value) {
    return (
      <div className="stack">
        {back}
        {shown && <Notice kind="danger" title={word(shown)} />}
      </div>
    );
  }
  const { topic, semantic } = value;
  const remove = async () => {
    try {
      await deleteTopic(topic.key);
      navigate("/knowledge");
    } catch (error) {
      setFailure(asFailure(error));
    }
  };
  const tabs: Tab[] = ["documents", "search", ...(isAdmin ? (["members", "settings"] as const) : [])];

  return (
    <div className="stack">
      {back}
      <Panel kind={LOOKS.knowledge} title={topic.name} subtitle={topic.description}>
        <div className="stack">
          {shown && <Notice kind="danger" title={word(shown)} />}
          <div className="tabs-scroll">
            <Tabs
              id="topic"
              label={t("knowledge.tab.label")}
              items={tabs.map((value) => ({
                value,
                label: t(`knowledge.tab.${value}`),
                count: value === "documents" ? topic.documents : undefined,
              }))}
              value={tab}
              onChange={setTab}
            />
          </div>
          <TabPanel tabs="topic" value="documents" current={tab}>
            <TopicDocuments topic={topic} semantic={semantic} onChanged={reload} />
          </TabPanel>
          <TabPanel tabs="topic" value="search" current={tab}>
            <TopicSearch topicKey={topic.key} />
          </TabPanel>
          {isAdmin && (
            <>
              <TabPanel tabs="topic" value="members" current={tab}>
                <TopicMembers topic={topic} />
              </TabPanel>
              <TabPanel tabs="topic" value="settings" current={tab}>
                <div className="stack">
                  <TopicForm
                    topic={topic}
                    submit={t("knowledge.form.save")}
                    onSave={async (draft) => {
                      await updateTopic(topic.key, topic.version, draft);
                      reload();
                    }}
                  />
                  {deleting ? (
                    <Approval
                      label={t("knowledge.delete")}
                      title={t("knowledge.deleteQuestion", { name: topic.name })}
                      note={t("knowledge.deleteNote")}
                      actions={[
                        { id: "delete", label: t("knowledge.delete"), variant: "danger" },
                        { id: "cancel", label: t("cancel") },
                      ]}
                      onDecide={(answer) => {
                        if (answer === "delete") void remove();
                        setDeleting(false);
                      }}
                    />
                  ) : (
                    <div className="row">
                      <Button variant="ghost" purpose="remove" onClick={() => setDeleting(true)}>
                        {t("knowledge.delete")}
                      </Button>
                    </div>
                  )}
                </div>
              </TabPanel>
            </>
          )}
        </div>
      </Panel>
    </div>
  );
}
