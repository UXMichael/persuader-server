import { Panel } from "@uxmichael/glut";
import { ProjectsProvider, RunsPage, type ProjectsContext } from "@uxmichael/persuader-projects";
import { useTexts } from "../i18n";
import { LOOKS } from "../kinds";

/** The workflows of all projects that run on a runner of this server; a browser itself runs none. */
export function RunsOverview({ context }: { context: ProjectsContext }) {
  const t = useTexts();
  return (
    <Panel kind={LOOKS.workflow} title={t("runs.title")} subtitle={t("runs.subtitle")}>
      <ProjectsProvider value={context}>
        <RunsPage />
      </ProjectsProvider>
    </Panel>
  );
}
