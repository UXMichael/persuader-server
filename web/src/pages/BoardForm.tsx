import { Button, Field, Notice, Select } from "@uxmichael/glut";
import { useState, type FormEvent } from "react";
import { createBoard, updateBoard, type Board, type ProjectTeam } from "../api";
import { useAction, useFailureText } from "../hooks";
import { useTexts } from "../i18n";
import { isAtField, NameFields } from "./NameFields";

/** Name and team of a board, for a drawer. */
export function BoardForm(props: {
  project: string;
  /** Those of the project. */
  teams: ProjectTeam[];
  /** null for a new one. */
  board: Board | null;
  onDone: (id: string) => void;
}) {
  const { project, teams, board, onDone } = props;
  const t = useTexts();
  const word = useFailureText();
  const [name, setName] = useState(board?.name ?? "");
  const [team, setTeam] = useState(board ? (board.team_id ?? "") : (teams[0]?.id ?? ""));
  const [saving, setSaving] = useState(false);
  const { failure, run } = useAction();
  const save = async (event: FormEvent) => {
    event.preventDefault();
    setSaving(true);
    const draft = { name, team_id: team || null };
    const saved = await run(async () => {
      if (board) await updateBoard(board.id, board.version, draft);
      onDone(board ? board.id : (await createBoard(project, draft)).id);
    });
    if (!saved) setSaving(false);
  };
  return (
    <form className="stack" onSubmit={(event) => void save(event)}>
      {failure && !isAtField(failure) && <Notice kind="danger" title={word(failure)} />}
      <NameFields name={name} onName={setName} failure={failure} />
      <Field
        label={t("boards.team")}
        hint={t("boards.teamHint")}
        error={failure?.issues.find(({ path }) => path === "team_id")?.message}
      >
        {(control) => (
          <Select {...control} value={team} onChange={({ target }) => setTeam(target.value)}>
            <option value="">{t("boards.noTeam")}</option>
            {teams.map(({ id, name }) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))}
          </Select>
        )}
      </Field>
      <div className="row row--end">
        <Button type="submit" variant="primary" disabled={saving}>
          {t("save")}
        </Button>
      </div>
    </form>
  );
}
