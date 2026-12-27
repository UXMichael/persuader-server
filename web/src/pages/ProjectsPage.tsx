import {
  Button,
  Checkbox,
  Drawer,
  Entry,
  EntryList,
  FieldError,
  Notice,
  Panel,
  SummaryCard,
  SummaryGrid,
} from "@uxmichael/glut";
import { useCallback, useState, type FormEvent } from "react";
import {
  createProject,
  deleteProject,
  getDirectory,
  getProject,
  listProjects,
  listTeams,
  updateProject,
  type Me,
  type Project,
  type ProjectTeam,
} from "../api";
import { navigate, useAction, useFailureText, useLoaded } from "../hooks";
import { useTexts } from "../i18n";
import { Question } from "../Question";
import { BoardForm } from "./BoardForm";
import { ProjectKnowledge } from "./ProjectKnowledge";
import { isAtField, NameFields } from "./NameFields";

const sum = (values: number[]) => values.reduce((total, value) => total + value, 0);

export function ProjectsPage({ me }: { me: Me }) {
  const t = useTexts();
  const word = useFailureText();
  const { value: projects, error } = useLoaded(listProjects);
  const { value: teams } = useLoaded(listTeams);
  const [creating, setCreating] = useState(false);
  const own = teams?.filter(({ manage }) => manage).map(({ id }) => id) ?? [];
  const canCreate = me.role === "admin" || own.length > 0;

  return (
    <Panel
      title={t("projects.title")}
      subtitle={t("projects.subtitle")}
      actions={
        canCreate && (
          <Button variant="primary" onClick={() => setCreating(true)}>
            {t("projects.new")}
          </Button>
        )
      }
    >
      {error && <Notice kind="danger" title={word(error)} />}
      {projects?.length === 0 && (
        <Notice kind="info" title={t("projects.none")}>
          <p>{t("projects.noneHint")}</p>
        </Notice>
      )}
      {!!projects?.length && (
        <SummaryGrid aria-label={t("projects.title")}>
          {projects.map((project) => (
            <SummaryCard
              key={project.id}
              title={project.name}
              detail={project.teams.map(({ name }) => name).join(", ") || t("projects.noTeam")}
              figures={[
                { label: t("boards.title"), value: project.boards.length },
                { label: t("projects.open"), value: sum(project.boards.map(({ open }) => open)) },
                { label: t("projects.done"), value: sum(project.boards.map(({ done }) => done)) },
              ]}
              onOpen={() => navigate(`/projects/${project.id}`)}
            />
          ))}
        </SummaryGrid>
      )}
      {creating && (
        <ProjectForm
          project={null}
          // Of a lead with one team it is clear which one.
          chosen={me.role !== "admin" && own.length === 1 ? own : []}
          onClose={() => setCreating(false)}
          onDone={(id) => navigate(`/projects/${id}`)}
        />
      )}
    </Panel>
  );
}

export function ProjectPage({ id }: { id: string }) {
  const t = useTexts();
  const word = useFailureText();
  const { value: project, error, reload } = useLoaded(useCallback(() => getProject(id), [id]));
  const [open, setOpen] = useState<"edit" | "board" | "delete" | null>(null);
  const { failure, run } = useAction();
  const shown = failure ?? error;
  const back = <Button onClick={() => navigate("/projects")}>{t("projects.back")}</Button>;

  if (!project) {
    return shown ? <Panel actions={back}>{<Notice kind="danger" title={word(shown)} />}</Panel> : null;
  }
  return (
    <div className="stack">
      <Panel
        title={project.name}
        subtitle={project.description}
        actions={
          <div className="row">
            {back}
            {project.can_delete && (
              <Button variant="ghost" onClick={() => setOpen("delete")}>
                {t("projects.delete")}
              </Button>
            )}
            {project.manage && <Button onClick={() => setOpen("edit")}>{t("projects.edit")}</Button>}
          </div>
        }
      >
        <div className="stack">
          {shown && <Notice kind="danger" title={word(shown)} />}
          {open === "delete" && (
            <Question
              title={t("projects.deleteQuestion", { name: project.name })}
              note={t("projects.deleteNote")}
              yes={t("projects.delete")}
              onYes={async () => {
                setOpen(null);
                if (await run(() => deleteProject(id))) navigate("/projects");
              }}
              onNo={() => setOpen(null)}
            />
          )}
        </div>
      </Panel>
      <Panel
        small
        title={t("boards.title")}
        actions={
          project.manage && (
            <Button small variant="primary" onClick={() => setOpen("board")}>
              {t("boards.new")}
            </Button>
          )
        }
      >
        {project.boards.length === 0 && <p className="muted">{t("boards.none")}</p>}
        <SummaryGrid aria-label={t("boards.title")}>
          {project.boards.map((board) => (
            <SummaryCard
              key={board.id}
              title={board.name}
              detail={project.teams.find((team) => team.id === board.team_id)?.name ?? t("boards.noTeam")}
              figures={[
                { label: t("projects.open"), value: board.open },
                { label: t("projects.done"), value: board.done },
              ]}
              onOpen={() => navigate(`/boards/${board.id}`)}
            />
          ))}
        </SummaryGrid>
      </Panel>
      <ProjectKnowledge project={project} onChanged={reload} />
      <Panel small title={t("projects.teams")}>
        {project.teams.length === 0 && <p className="muted">{t("projects.onlyAdmins")}</p>}
        <EntryList aria-label={t("projects.teams")}>
          {project.teams.map((team) => (
            <TeamEntry key={team.id} team={team} />
          ))}
        </EntryList>
      </Panel>
      {open === "edit" && (
        <ProjectForm
          project={project}
          chosen={project.teams.map((team) => team.id)}
          onClose={() => setOpen(null)}
          onDone={() => {
            setOpen(null);
            reload();
          }}
        />
      )}
      {open === "board" && (
        <Drawer className="side" title={t("boards.new")} onClose={() => setOpen(null)}>
          <BoardForm
            project={project.id}
            teams={project.teams}
            board={null}
            onDone={(board) => navigate(`/boards/${board}`)}
          />
        </Drawer>
      )}
    </div>
  );
}

function TeamEntry({ team }: { team: ProjectTeam }) {
  const t = useTexts();
  const names = (role: string) => team.members.filter((member) => member.role === role).map(({ name }) => name);
  const [leads, members] = [names("lead"), names("member")];
  return (
    <Entry
      title={team.name}
      description={
        [
          ...(leads.length ? [t("projects.leads", { names: leads.join(", ") })] : []),
          ...(members.length ? [t("projects.members", { names: members.join(", ") })] : []),
        ].join(" · ") || t("projects.nobody")
      }
    />
  );
}

function ProjectForm(props: {
  /** null for a new one. */
  project: Project | null;
  chosen: string[];
  onClose: () => void;
  onDone: (id: string) => void;
}) {
  const { project, onClose, onDone } = props;
  const t = useTexts();
  const word = useFailureText();
  const { value: directory, error } = useLoaded(getDirectory);
  const [name, setName] = useState(project?.name ?? "");
  const [description, setDescription] = useState(project?.description ?? "");
  const [teams, setTeams] = useState(props.chosen);
  const [saving, setSaving] = useState(false);
  const { failure, run } = useAction();
  const save = async (event: FormEvent) => {
    event.preventDefault();
    setSaving(true);
    const draft = { name, description, teams };
    const saved = await run(async () => {
      if (project) await updateProject(project.id, project.version, draft);
      onDone(project ? project.id : (await createProject(draft)).id);
    });
    if (!saved) setSaving(false);
  };
  const problem = isAtField(failure) ? error : (failure ?? error);
  const teamsError = failure?.issues.find(({ path }) => path === "teams")?.message;

  return (
    <Drawer
      className="side"
      title={project ? t("projects.editTitle", { name: project.name }) : t("projects.new")}
      onClose={onClose}
    >
      <form className="stack" onSubmit={(event) => void save(event)}>
        {problem && <Notice kind="danger" title={word(problem)} />}
        <NameFields
          name={name}
          onName={setName}
          description={description}
          onDescription={setDescription}
          failure={failure}
        />
        <fieldset className="choices" aria-describedby="project-teams-hint project-teams-error">
          <legend>{t("projects.teams")}</legend>
          {directory?.teams.map((team) => (
            <Checkbox
              key={team.id}
              checked={teams.includes(team.id)}
              onChange={({ target }) =>
                setTeams(target.checked ? [...teams, team.id] : teams.filter((id) => id !== team.id))
              }
            >
              {team.name}
            </Checkbox>
          ))}
          <p className="muted" id="project-teams-hint">
            {directory?.teams.length === 0 ? t("projects.noTeams") : t("projects.teamsHint")}
          </p>
          {teamsError && <FieldError id="project-teams-error">{t("projects.ownTeam")}</FieldError>}
        </fieldset>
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
