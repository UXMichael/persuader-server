import { Approval, Badge, Button, Entry, EntryList, Notice, Panel } from "@uxmichael/glut";
import { useCallback, useState } from "react";
import { deleteProfile, listProfiles, listUsers, type ApiFailure, type Profile } from "../api";
import { asFailure, navigate, useFailureText, useLoaded } from "../hooks";
import { formatDate, useTexts } from "../i18n";
import { ProfileEditor } from "./ProfileEditor";

/** The environment profiles of a user: `me`, or for administrators the id of another one. */
export function ProfilesPage({ user }: { user: string }) {
  const t = useTexts();
  const word = useFailureText();
  const { value: profiles, error, reload } = useLoaded(useCallback(() => listProfiles(user), [user]));
  const loadName = useCallback(
    async () => (user === "me" ? null : ((await listUsers()).find(({ id }) => id === user)?.name ?? null)),
    [user],
  );
  const { value: owner } = useLoaded(loadName);
  const [editing, setEditing] = useState<Profile | "new" | null>(null);
  const [deleting, setDeleting] = useState<Profile | null>(null);
  const [failure, setFailure] = useState<ApiFailure | null>(null);

  if (editing) {
    return (
      <ProfileEditor
        user={user}
        profile={editing === "new" ? null : editing}
        onDone={() => {
          setEditing(null);
          reload();
        }}
        onCancel={() => setEditing(null)}
      />
    );
  }
  const remove = async (profile: Profile) => {
    setFailure(null);
    try {
      await deleteProfile(profile.id);
    } catch (error) {
      setFailure(asFailure(error));
    }
    reload();
  };
  const shown = failure ?? error;

  return (
    <Panel
      title={owner ? t("profiles.titleOf", { name: owner }) : t("profiles.title")}
      subtitle={t("profiles.subtitle")}
      actions={
        <div className="row">
          {user !== "me" && <Button onClick={() => navigate("/users")}>{t("profiles.back")}</Button>}
          <Button variant="primary" onClick={() => setEditing("new")}>
            {t("profiles.new")}
          </Button>
        </div>
      }
    >
      <div className="stack">
        {shown && <Notice kind="danger" title={word(shown)} />}
        {deleting && (
          <Approval
            key={deleting.id}
            label={t("profiles.delete")}
            title={t("profiles.deleteQuestion", { name: deleting.name })}
            actions={[
              { id: "delete", label: t("profiles.delete"), variant: "danger" },
              { id: "cancel", label: t("cancel") },
            ]}
            onDecide={(answer) => {
              if (answer === "delete") void remove(deleting);
              setDeleting(null);
            }}
          />
        )}
        {profiles?.length === 0 && (
          <Notice kind="info" title={t("profiles.none")}>
            <p>{t("profiles.noneHint")}</p>
          </Notice>
        )}
        {!!profiles?.length && (
          <EntryList aria-label={t("profiles.title")}>
            {profiles.map((profile) => (
              <Entry
                key={profile.id}
                title={profile.name}
                meta={t("profiles.changed", { date: formatDate(profile.updated_at) })}
                badges={<Badge>{t("profiles.settings", { count: Object.keys(profile.config as object).length })}</Badge>}
                description={profile.description}
                actions={
                  <>
                    <Button
                      small
                      variant="ghost"
                      aria-label={`${t("profiles.delete")}: ${profile.name}`}
                      onClick={() => setDeleting(profile)}
                    >
                      {t("profiles.delete")}
                    </Button>
                    <Button small aria-label={`${t("profiles.edit")}: ${profile.name}`} onClick={() => setEditing(profile)}>
                      {t("profiles.edit")}
                    </Button>
                  </>
                }
              />
            ))}
          </EntryList>
        )}
      </div>
    </Panel>
  );
}
