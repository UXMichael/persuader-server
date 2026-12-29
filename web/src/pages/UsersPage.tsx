import { Approval, Badge, Button, DataTable, Notice, Panel, Select, type BadgeState } from "@uxmichael/glut";
import { useState } from "react";
import { deleteUser, listUsers, updateUser, type ApiFailure, type Me, type Role, type User, type UserState } from "../api";
import { asFailure, navigate, useFailureText, useLoaded } from "../hooks";
import { formatDate, useTexts } from "../i18n";
import { LOOKS } from "../kinds";

/** A new account waits for an administrator. */
const STATES: Record<UserState, BadgeState> = { pending: "incomplete", active: "done", blocked: "failed" };

export function UsersPage({ me }: { me: Me }) {
  const t = useTexts();
  const word = useFailureText();
  const { value: users, error, reload } = useLoaded(listUsers);
  const [failure, setFailure] = useState<ApiFailure | null>(null);
  const [deleting, setDeleting] = useState<User | null>(null);

  const run = async (action: Promise<unknown>) => {
    setFailure(null);
    try {
      await action;
    } catch (error) {
      setFailure(asFailure(error));
    }
    reload();
  };
  const stateButton = (user: User) => {
    const next: UserState = user.state === "active" ? "blocked" : "active";
    const label = next === "active" ? t("users.activate") : t("users.block");
    return (
      <Button
        small
        variant={user.state === "pending" ? "primary" : "secondary"}
        purpose={next === "active" ? "start" : "remove"}
        aria-label={`${label}: ${user.name}`}
        onClick={() => void run(updateUser(user.id, { state: next }))}
      >
        {label}
      </Button>
    );
  };
  const shown = failure ?? error;

  return (
    <Panel kind={LOOKS.person} title={t("users.title")} subtitle={t("users.subtitle")}>
      <div className="stack">
        {shown && <Notice kind="danger" title={word(shown)} />}
        {deleting && (
          <Approval
            key={deleting.id}
            label={t("users.delete")}
            title={t("users.deleteQuestion", { name: deleting.name })}
            note={t("users.deleteNote")}
            actions={[
              { id: "delete", label: t("users.delete"), variant: "danger" },
              { id: "cancel", label: t("cancel") },
            ]}
            onDecide={(answer) => {
              if (answer === "delete") void run(deleteUser(deleting.id));
              setDeleting(null);
            }}
          />
        )}
        <div className="scroll">
          <DataTable
            label={t("users.title")}
            rows={users ?? []}
            rowKey={(user) => user.id}
            columns={[
              {
                key: "name",
                header: t("users.name"),
                cell: (user) => (
                  <>
                    <strong>{user.name}</strong>
                    {user.email && <div className="muted">{user.email}</div>}
                  </>
                ),
              },
              {
                key: "state",
                header: t("users.state"),
                cell: (user) => <Badge state={STATES[user.state]}>{t(`state.${user.state}`)}</Badge>,
              },
              {
                key: "role",
                header: t("users.role"),
                cell: (user) =>
                  user.id === me.id ? (
                    t(`role.${user.role}`)
                  ) : (
                    <Select
                      quiet
                      aria-label={t("users.roleOf", { name: user.name })}
                      value={user.role}
                      onChange={(event) => void run(updateUser(user.id, { role: event.target.value as Role }))}
                    >
                      <option value="user">{t("role.user")}</option>
                      <option value="admin">{t("role.admin")}</option>
                    </Select>
                  ),
              },
              { key: "login", header: t("users.lastLogin"), cell: (user) => formatDate(user.last_login_at) },
              {
                key: "actions",
                header: t("users.actions"),
                cell: (user) =>
                  user.id === me.id ? (
                    <span className="muted">{t("users.you")}</span>
                  ) : (
                    <div className="row">
                      {stateButton(user)}
                      <Button
                        small
                        aria-label={t("users.profilesOf", { name: user.name })}
                        onClick={() => navigate(`/users/${user.id}`)}
                      >
                        {t("nav.profiles")}
                      </Button>
                      <Button
                        small
                        variant="ghost"
                        purpose="remove"
                        aria-label={`${t("users.delete")}: ${user.name}`}
                        onClick={() => setDeleting(user)}
                      >
                        {t("users.delete")}
                      </Button>
                    </div>
                  ),
              },
            ]}
          />
        </div>
      </div>
    </Panel>
  );
}
