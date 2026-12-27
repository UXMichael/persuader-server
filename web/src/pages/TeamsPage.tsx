import { Badge, Button, Drawer, Entry, EntryList, Field, Notice, Panel, Select, Typeahead } from "@uxmichael/glut";
import { useCallback, useState, type FormEvent } from "react";
import {
  createTeam,
  deleteTeam,
  getDirectory,
  listTeams,
  removeMember,
  setMember,
  updateTeam,
  type Directory,
  type Me,
  type Team,
  type TeamRole,
} from "../api";
import { useAction, useFailureText, useLoaded } from "../hooks";
import { useTexts } from "../i18n";
import { Question } from "../Question";
import { isAtField, NameFields } from "./NameFields";

export function TeamsPage({ me }: { me: Me }) {
  const t = useTexts();
  const word = useFailureText();
  const { value: teams, error, reload } = useLoaded(listTeams);
  const isAdmin = me.role === "admin";
  const managesAny = teams?.some(({ manage }) => manage) ?? false;
  const loadDirectory = useCallback(async () => (managesAny ? getDirectory() : null), [managesAny]);
  const { value: directory } = useLoaded(loadDirectory);
  const [editing, setEditing] = useState<Team | "new" | null>(null);
  const [deleting, setDeleting] = useState<Team | null>(null);
  const { failure, run } = useAction();
  const change = async (action: () => Promise<unknown>) => {
    await run(action);
    reload();
  };
  const shown = failure ?? error;

  return (
    <div className="stack">
      <Panel
        title={t("teams.title")}
        subtitle={t("teams.subtitle")}
        actions={
          isAdmin && (
            <Button variant="primary" onClick={() => setEditing("new")}>
              {t("teams.new")}
            </Button>
          )
        }
      >
        <div className="stack">
          {shown && <Notice kind="danger" title={word(shown)} />}
          {deleting && (
            <Question
              key={deleting.id}
              title={t("teams.deleteQuestion", { name: deleting.name })}
              note={t("teams.deleteNote")}
              yes={t("teams.delete")}
              onYes={() => {
                void change(() => deleteTeam(deleting.id));
                setDeleting(null);
              }}
              onNo={() => setDeleting(null)}
            />
          )}
          {teams?.length === 0 && (
            <Notice kind="info" title={isAdmin ? t("teams.none") : t("teams.noneMember")}>
              <p>{isAdmin ? t("teams.noneHint") : t("teams.noneMemberHint")}</p>
            </Notice>
          )}
        </div>
      </Panel>
      {teams?.map((team) => (
        <TeamPanel
          key={team.id}
          me={me}
          team={team}
          directory={directory}
          onChange={change}
          onEdit={() => setEditing(team)}
          onDelete={isAdmin ? () => setDeleting(team) : undefined}
        />
      ))}
      {editing && (
        <TeamForm
          key={editing === "new" ? "new" : editing.id}
          team={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
          onDone={() => {
            setEditing(null);
            reload();
          }}
        />
      )}
    </div>
  );
}

function TeamPanel(props: {
  me: Me;
  team: Team;
  directory: Directory | null;
  onChange: (action: () => Promise<unknown>) => Promise<void>;
  onEdit: () => void;
  onDelete?: () => void;
}) {
  const { me, team, directory, onChange, onEdit, onDelete } = props;
  const t = useTexts();
  /** A lead gives up their own role, which they cannot take back. */
  const [leaving, setLeaving] = useState<(() => Promise<unknown>) | null>(null);
  const isOwnLead = (id: string) => id === me.id && me.role !== "admin";
  const act = (id: string, action: () => Promise<unknown>) =>
    isOwnLead(id) ? setLeaving(() => action) : void onChange(action);
  const people = directory?.people.filter(({ id }) => !team.members.some((member) => member.id === id));

  return (
    <Panel
      small
      title={team.name}
      subtitle={team.description}
      actions={
        <div className="row">
          {onDelete && (
            <Button small variant="ghost" aria-label={`${t("teams.delete")}: ${team.name}`} onClick={onDelete}>
              {t("teams.delete")}
            </Button>
          )}
          {team.manage && (
            <Button small aria-label={`${t("teams.edit")}: ${team.name}`} onClick={onEdit}>
              {t("teams.edit")}
            </Button>
          )}
        </div>
      }
    >
      <div className="stack">
        {leaving && (
          <Question
            title={t("teams.leaveQuestion", { team: team.name })}
            note={t("teams.leaveNote")}
            yes={t("teams.leave")}
            onYes={() => {
              void onChange(leaving);
              setLeaving(null);
            }}
            onNo={() => setLeaving(null)}
          />
        )}
        {team.members.length === 0 && <p className="muted">{t("teams.noMembers")}</p>}
        {team.members.length > 0 && (
          <EntryList aria-label={t("teams.members", { name: team.name })}>
            {team.members.map((member) => (
              <Entry
                key={member.id}
                title={member.name}
                badges={
                  <>
                    {!team.manage && member.role === "lead" && <Badge tone="brand">{t("teams.role.lead")}</Badge>}
                    {!member.active && <Badge tone="danger">{t("teams.inactive")}</Badge>}
                  </>
                }
                actions={
                  team.manage && (
                    <>
                      <Select
                        quiet
                        aria-label={t("teams.roleOf", { name: member.name })}
                        value={member.role}
                        disabled={!member.active}
                        onChange={({ target }) =>
                          act(member.id, () => setMember(team.id, member.id, target.value as TeamRole))
                        }
                      >
                        <option value="member">{t("teams.role.member")}</option>
                        <option value="lead">{t("teams.role.lead")}</option>
                      </Select>
                      <Button
                        small
                        variant="ghost"
                        aria-label={t("teams.removeNamed", { name: member.name, team: team.name })}
                        onClick={() => act(member.id, () => removeMember(team.id, member.id))}
                      >
                        {t("teams.remove")}
                      </Button>
                    </>
                  )
                }
              />
            ))}
          </EntryList>
        )}
        {team.manage && people && (
          <Field label={t("teams.add")} hint={t("teams.addHint")}>
            {(control) => (
              <Typeahead
                id={control.id}
                describedBy={control["aria-describedby"]}
                options={people.map(({ id, name, email }) => ({ value: id, label: name, detail: email ?? undefined }))}
                value=""
                onChange={(user) => void onChange(() => setMember(team.id, user, "member"))}
              />
            )}
          </Field>
        )}
      </div>
    </Panel>
  );
}

function TeamForm(props: { team: Team | null; onClose: () => void; onDone: () => void }) {
  const { team, onClose, onDone } = props;
  const t = useTexts();
  const word = useFailureText();
  const [name, setName] = useState(team?.name ?? "");
  const [description, setDescription] = useState(team?.description ?? "");
  const [saving, setSaving] = useState(false);
  const { failure, run } = useAction();
  const save = async (event: FormEvent) => {
    event.preventDefault();
    setSaving(true);
    const draft = { name, description };
    if (await run(() => (team ? updateTeam(team.id, team.version, draft) : createTeam(draft)))) onDone();
    else setSaving(false);
  };
  return (
    <Drawer
      className="side"
      title={team ? t("teams.editTitle", { name: team.name }) : t("teams.new")}
      onClose={onClose}
    >
      <form className="stack" onSubmit={(event) => void save(event)}>
        {failure && !isAtField(failure) && <Notice kind="danger" title={word(failure)} />}
        <NameFields
          name={name}
          onName={setName}
          description={description}
          onDescription={setDescription}
          failure={failure}
        />
        <div className="row row--end">
          <Button onClick={onClose}>{t("cancel")}</Button>
          <Button type="submit" variant="primary" disabled={saving}>
            {t("save")}
          </Button>
        </div>
      </form>
    </Drawer>
  );
}
