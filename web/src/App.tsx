import { Badge, Button, LabelsProvider, NavBar, Notice, Panel } from "@uxmichael/glut";
import { areaOf, isWide, ProjectPages, ProjectsProvider, type ProjectsContext } from "@uxmichael/persuader-projects";
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ApiFailure,
  chooseServer,
  chosenServer,
  forgetServer,
  getInfo,
  getMe,
  isDesktop,
  openLink,
  live,
  projectsApi,
  saveFile,
  signOut,
  type Info,
  type Me,
  type ProjectWithTopics,
} from "./api";
import { asFailure, navigate, useAddress, useFailureText } from "./hooks";
import { Brand, LanguageSelect } from "./Header";
import { useLanguage, useTexts } from "./i18n";
import { LOOKS } from "./kinds";
import { AccountPage } from "./pages/AccountPage";
import { ClaimPage, hasClaim } from "./pages/ClaimPage";
import { ConnectPage } from "./pages/ConnectPage";
import { ExtensionsPage } from "./pages/ExtensionsPage";
import { KnowledgePage } from "./pages/KnowledgePage";
import { LoginPage } from "./pages/LoginPage";
import { PluginsPage } from "./pages/PluginsPage";
import { RunnersPage } from "./pages/RunnersPage";
import { RunsOverview } from "./pages/RunsOverview";
import { ProfilesPage } from "./pages/ProfilesPage";
import { ProjectKnowledge } from "./pages/ProjectKnowledge";
import { ProvidersPage } from "./pages/ProvidersPage";
import { ServerPage } from "./pages/ServerPage";
import { SystemPage } from "./pages/SystemPage";
import { TopicPage } from "./pages/TopicPage";
import { UsersPage } from "./pages/UsersPage";

type State =
  | { kind: "loading" }
  | { kind: "failed"; failure: ApiFailure }
  /** The desktop app knows no server yet. */
  | { kind: "no-server" }
  | { kind: "signed-out"; info: Info }
  | { kind: "signed-in"; info: Info; me: Me };

export function App() {
  const t = useTexts();
  const [state, setState] = useState<State>({ kind: "loading" });

  const load = useCallback(async () => {
    if (isDesktop && !chosenServer()) return setState({ kind: "no-server" });
    try {
      const info = await getInfo();
      try {
        setState({ kind: "signed-in", info, me: await getMe() });
      } catch (error) {
        if (asFailure(error).code !== "sign_in_required") throw error;
        setState(isDesktop ? { kind: "no-server" } : { kind: "signed-out", info });
      }
    } catch (error) {
      setState({ kind: "failed", failure: asFailure(error) });
    }
  }, []);
  useEffect(() => void load(), [load]);

  const leaveServer = () => {
    chooseServer(null);
    navigate("/", { replace: true });
    setState({ kind: "no-server" });
  };
  const leave = async () => {
    const server = chosenServer();
    try {
      await signOut();
    } catch (error) {
      // Then there is no session any more, which is what the user wants.
      if (asFailure(error).code !== "sign_in_required") return setState({ kind: "failed", failure: asFailure(error) });
    }
    if (isDesktop && server) {
      await forgetServer(server);
      return leaveServer();
    }
    navigate("/", { replace: true });
    await load();
  };

  const labels = useMemo(
    () => ({
      drawer: { close: t("close") },
    }),
    [t],
  );

  return (
    <LabelsProvider value={labels}>
      <div className="g-root app">
        {state.kind === "signed-in" ? (
          <SignedIn {...state} onReload={load} onLeave={leave} onLeaveServer={leaveServer} />
        ) : (
          <>
            <NavBar brand={<Brand />} label={t("nav.label")}>
              <div className="nav-end">
                <LanguageSelect />
              </div>
            </NavBar>
            <main className="page page--narrow">
              {state.kind === "failed" && (
                <Failed failure={state.failure} onRetry={load} onLeaveServer={isDesktop ? leaveServer : undefined} />
              )}
              {state.kind === "no-server" && <ServerPage onConnected={load} />}
              {state.kind === "signed-out" && <LoginPage providers={state.info.providers} />}
            </main>
          </>
        )}
      </div>
    </LabelsProvider>
  );
}

function Failed(props: { failure: ApiFailure; onRetry: () => void; onLeaveServer?: () => void }) {
  const t = useTexts();
  const word = useFailureText();
  return (
    <Panel>
      <Notice kind="danger" title={word(props.failure)} />
      <div className="row row--end">
        {props.onLeaveServer && <Button onClick={props.onLeaveServer}>{t("server.other")}</Button>}
        <Button variant="primary" onClick={props.onRetry}>
          {t("retry")}
        </Button>
      </div>
    </Panel>
  );
}

interface SignedInProps {
  info: Info;
  me: Me;
  onReload: () => void;
  onLeave: () => void;
  onLeaveServer: () => void;
}

/** What this server knows about a project and the shared pages do not. */
const projectExtra: ProjectsContext["projectExtra"] = (project, reload) => (
  <ProjectKnowledge project={project as ProjectWithTopics} onChanged={reload} />
);

function SignedIn({ info, me, onReload, onLeave, onLeaveServer }: SignedInProps) {
  const t = useTexts();
  const language = useLanguage();
  const address = useAddress();
  const [, area = "", id] = address.pathname.split("/");
  const isAdmin = me.role === "admin";
  const isActive = me.state === "active";

  const projectArea = areaOf(address.pathname);
  const projects = useMemo<ProjectsContext>(
    () => ({ api: projectsApi, live, me, language: language, navigate, openLink, saveFile, projectExtra }),
    [me, language],
  );

  const items = [
    { value: "", label: t("nav.profiles"), kind: LOOKS.profile, group: "profiles" },
    { value: "portfolios", label: t("nav.portfolios"), kind: LOOKS.portfolio, group: "work" },
    { value: "projects", label: t("nav.projects"), kind: LOOKS.project, group: "work" },
    { value: "teams", label: t("nav.teams"), kind: LOOKS.team, group: "work" },
    { value: "runs", label: t("nav.runs"), kind: LOOKS.workflow, group: "work" },
    { value: "knowledge", label: t("nav.knowledge"), kind: LOOKS.knowledge, group: "tools" },
    { value: "extensions", label: t("nav.extensions"), kind: LOOKS.extension, group: "tools" },
    ...(isAdmin
      ? [
          { value: "users", label: t("nav.users"), kind: LOOKS.person, group: "admin" },
          { value: "plugins", label: t("nav.plugins"), kind: LOOKS.plugin, group: "admin" },
          { value: "runners", label: t("nav.runners"), kind: LOOKS.runner, group: "admin" },
          { value: "providers", label: t("nav.providers"), kind: LOOKS.provider, group: "admin" },
          { value: "system", label: t("nav.system"), kind: LOOKS.server, group: "admin" },
        ]
      : []),
    { value: "account", label: t("nav.account"), kind: LOOKS.person, group: "account" },
  ];

  const page = () => {
    if (hasClaim() && !isAdmin) return <ClaimPage me={me} onDone={onReload} onLeave={onLeave} />;
    if (!isActive) return <Waiting me={me} onRetry={onReload} />;
    if (area === "connect" && !isDesktop) return <ConnectPage me={me} parameters={address.searchParams} />;
    if (projectArea) {
      return (
        <ProjectsProvider value={projects}>
          <ProjectPages path={address.pathname} />
        </ProjectsProvider>
      );
    }
    if (area === "runs") return <RunsOverview context={projects} />;
    if (area === "account") return <AccountPage me={me} providers={info.providers} />;
    if (area === "knowledge") {
      return id ? <TopicPage key={id} topicKey={id} isAdmin={isAdmin} /> : <KnowledgePage isAdmin={isAdmin} />;
    }
    if (area === "extensions") return <ExtensionsPage isAdmin={isAdmin} />;
    if (area === "plugins" && isAdmin) return <PluginsPage />;
    if (area === "runners" && isAdmin) return <RunnersPage />;
    if (area === "providers" && isAdmin) return <ProvidersPage />;
    if (area === "system" && isAdmin) return <SystemPage />;
    if (area === "users" && isAdmin) {
      return id ? <ProfilesPage key={id} user={id} /> : <UsersPage me={me} />;
    }
    return <ProfilesPage key="me" user="me" />;
  };

  // A sign-in that failed while somebody is signed in: connecting another account.
  const loginError = address.searchParams.get("login_error");

  return (
    <>
      <NavBar
        brand={<Brand />}
        label={t("nav.label")}
        items={isActive ? items : []}
        value={area === "connect" ? null : (projectArea ?? area)}
        onChange={(value) => navigate(`/${value}`)}
      >
        <div className="nav-end">
          {isDesktop && (
            <Button small variant="ghost" title={t("server.change")} onClick={onLeaveServer}>
              {new URL(chosenServer()!).host}
            </Button>
          )}
          <LanguageSelect />
          <span className="muted">{me.name}</span>
          {isAdmin && <Badge tone="brand">{t("role.admin")}</Badge>}
          <Button small onClick={onLeave}>
            {t("signOut")}
          </Button>
        </div>
      </NavBar>
      <main className={isWide(address.pathname) ? "page page--wide" : "page"}>
        {loginError && <LoginError reason={loginError} />}
        {page()}
        <p className="version muted">persuader-server {info.version}</p>
      </main>
    </>
  );
}

function LoginError({ reason }: { reason: string }) {
  const t = useTexts();
  return (
    <Notice
      kind="danger"
      title={reason === "account_taken" ? t("login.error.account_taken") : t("login.error.login_failed")}
    />
  );
}

function Waiting({ me, onRetry }: { me: Me; onRetry: () => void }) {
  const t = useTexts();
  return (
    <Panel title={t("waiting.title")} className="page--narrow">
      <Notice kind="info" title={me.state === "blocked" ? t("waiting.blocked") : t("waiting.pending")}>
        <p>{t("waiting.hint", { account: me.email ?? me.name })}</p>
      </Notice>
      <div className="row row--end">
        <Button onClick={onRetry}>{t("waiting.check")}</Button>
      </div>
    </Panel>
  );
}
