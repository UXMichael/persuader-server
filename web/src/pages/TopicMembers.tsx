import { Button, DataTable, Notice, Select, Typeahead } from "@uxmichael/glut";
import { useCallback, useId } from "react";
import { deleteTopicMember, listTopicMembers, listUsers, setTopicMember, type Topic } from "../api";
import { useAction, useFailureText, useLoaded } from "../hooks";
import { useTexts } from "../i18n";

/** Who may read a topic and change its documents. */
export function TopicMembers({ topic }: { topic: Topic }) {
  const t = useTexts();
  const word = useFailureText();
  const field = useId();
  const { value: members, error, reload } = useLoaded(useCallback(() => listTopicMembers(topic.key), [topic.key]));
  const { value: users } = useLoaded(listUsers);
  const { failure, run } = useAction();
  const change = async (action: () => Promise<unknown>) => {
    await run(action);
    reload();
  };
  const shown = failure ?? error;
  // Administrators may do everything anyway.
  const others = (users ?? []).filter(
    ({ id, role }) => role !== "admin" && !members?.some((member) => member.user_id === id),
  );

  return (
    <div className="stack">
      {shown && <Notice kind="danger" title={word(shown)} />}
      <p className="muted">{topic.everyone ? t("knowledge.member.everyone") : t("knowledge.member.selected")}</p>
      <div className="g-field">
        <label htmlFor={field}>{t("knowledge.member.add")}</label>
        <Typeahead
          id={field}
          options={others.map(({ id, name, email }) => ({ value: id, label: name, detail: email ?? undefined }))}
          value=""
          placeholder={t("knowledge.member.placeholder")}
          onChange={(id) => void change(() => setTopicMember(topic.key, id, topic.everyone))}
        />
      </div>
      <div className="scroll">
        <DataTable
          label={t("knowledge.tab.members")}
          rows={members ?? []}
          rowKey={(member) => member.user_id}
          empty={members && <span className="muted">{t("knowledge.member.none")}</span>}
          columns={[
            {
              key: "name",
              header: t("knowledge.member.name"),
              cell: (member) => (
                <>
                  <strong>{member.name}</strong>
                  {member.email && <div className="muted">{member.email}</div>}
                </>
              ),
            },
            {
              key: "rights",
              header: t("knowledge.member.rights"),
              cell: (member) => (
                <Select
                  quiet
                  aria-label={t("knowledge.member.rightsOf", { name: member.name })}
                  value={member.can_edit ? "edit" : "read"}
                  onChange={(event) => void change(() => setTopicMember(topic.key, member.user_id, event.target.value === "edit"))}
                >
                  <option value="read">{t("knowledge.member.read")}</option>
                  <option value="edit">{t("knowledge.member.edit")}</option>
                </Select>
              ),
            },
            {
              key: "actions",
              header: t("knowledge.member.actions"),
              cell: (member) => (
                <Button
                  small
                  variant="ghost"
                  purpose="remove"
                  aria-label={`${t("knowledge.member.remove")}: ${member.name}`}
                  onClick={() => void change(() => deleteTopicMember(topic.key, member.user_id))}
                >
                  {t("knowledge.member.remove")}
                </Button>
              ),
            },
          ]}
        />
      </div>
    </div>
  );
}
