import { Badge, Button, LabelsProvider, NavBar, Notice, Panel, Select } from "@uxmichael/glut";
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ApiFailure,
  chooseServer,
  chosenServer,
  forgetServer,
  getInfo,
  getMe,
  isDesktop,
  signOut,
  type Info,
  type Me,
} from "./api";
import { asFailure, navigate, useAddress, useFailureText } from "./hooks";
import { LANGUAGES, setLanguage, useTexts, type Language } from "./i18n";
import { AccountPage } from "./pages/AccountPage";
import { BoardPage } from "./pages/BoardPage";
import { ConnectPage } from "./pages/ConnectPage";
import { ExtensionsPage } from "./pages/ExtensionsPage";
import { KnowledgePage } from "./pages/KnowledgePage";
import { LoginPage } from "./pages/LoginPage";
import { ProfilesPage } from "./pages/ProfilesPage";
import { ProjectPage, ProjectsPage } from "./pages/ProjectsPage";
import { ProvidersPage } from "./pages/ProvidersPage";
import { ServerPage } from "./pages/ServerPage";
import { SystemPage } from "./pages/SystemPage";
import { TeamsPage } from "./pages/TeamsPage";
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
      kanbanBoard: {
        empty: t("boards.empty"),
        keys: t("boards.keys"),
        moved: (card: string, lane: string) => t("boards.moved", { card, lane }),
      },
      typeahead: { noMatch: t("noMatch"), more: (count: number) => t("moreMatches", { count }) },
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
            <NavBar brand={t("brand")} label={t("nav.label")}>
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

function LanguageSelect() {
  const t = useTexts();
  return (
    <Select
      quiet
      aria-label={t("language")}
      title={t("language")}
      value={document.documentElement.lang}
      onChange={(event) => setLanguage(event.target.value as Language)}
    >
      {Object.entries(LANGUAGES).map(([id, name]) => (
        <option key={id} value={id}>
          {name}
        </option>
      ))}
    </Select>
  );
}

interface SignedInProps {
  info: Info;
  me: Me;
  onReload: () => void;
  onLeave: () => void;
  onLeaveServer: () => void;
}

function SignedIn({ info, me, onReload, onLeave, onLeaveServer }: SignedInProps) {
  const t = useTexts();
  const address = useAddress();
  const [, area = "", id] = address.pathname.split("/");
  const isAdmin = me.role === "admin";
  const isActive = me.state === "active";

  const items = [
    { value: "", label: t("nav.profiles") },
    { value: "projects", label: t("nav.projects") },
    { value: "teams", label: t("nav.teams") },
    { value: "knowledge", label: t("nav.knowledge") },
    { value: "extensions", label: t("nav.extensions") },
    ...(isAdmin
      ? [
          { value: "users", label: t("nav.users") },
          { value: "providers", label: t("nav.providers") },
          { value: "system", label: t("nav.system") },
        ]
      : []),
    { value: "account", label: t("nav.account") },
  ];

  const page = () => {
    if (!isActive) return <Waiting me={me} onRetry={onReload} />;
    if (area === "connect" && !isDesktop) return <ConnectPage me={me} parameters={address.searchParams} />;
    if (area === "projects") return id ? <ProjectPage key={id} id={id} /> : <ProjectsPage me={me} />;
    if (area === "boards" && id) return <BoardPage key={id} id={id} me={me} />;
    if (area === "teams") return <TeamsPage me={me} />;
    if (area === "account") return <AccountPage me={me} providers={info.providers} />;
    if (area === "knowledge") {
      return id ? <TopicPage key={id} topicKey={id} isAdmin={isAdmin} /> : <KnowledgePage isAdmin={isAdmin} />;
    }
    if (area === "extensions") return <ExtensionsPage isAdmin={isAdmin} />;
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
        brand={t("brand")}
        label={t("nav.label")}
        items={isActive ? items : []}
        value={area === "connect" ? null : area === "boards" ? "projects" : area}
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
      <main className={area === "boards" ? "page page--wide" : "page"}>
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
