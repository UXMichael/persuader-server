import { Button, CodeBlock, LabelsProvider, NavBar, Notice, Panel, Stepper } from "@uxmichael/glut";
import { useEffect, useMemo, useState } from "react";
import { Brand, LanguageSelect } from "../Header";
import { asFailure } from "../hooks";
import { useTexts, type Key } from "../i18n";
import * as api from "./api";
import { useIssues, type Issues } from "./fields";
import { chosenProviders, joins, MAIN, newDraft, type Draft } from "./state";
import {
  AdminStep,
  DatabaseStep,
  MainProviderStep,
  MoreProvidersStep,
  ServerStep,
  SummaryStep,
  type StepProps,
} from "./steps";

type Step = "database" | "server" | "signIn" | "more" | "admin" | "summary";

const TITLES: Record<Step, Key> = {
  database: "setup.step.database",
  server: "setup.step.server",
  signIn: "setup.step.signIn",
  more: "setup.step.more",
  admin: "setup.step.admin",
  summary: "setup.step.summary",
};
const SUBTITLES: Record<Step, Key> = {
  database: "setup.database.subtitle",
  server: "setup.server.subtitle",
  signIn: "setup.provider.subtitle",
  more: "setup.more.subtitle",
  admin: "setup.admin.subtitle",
  summary: "setup.summary.subtitle",
};
/** Where a mistake that only the installation finds can be corrected. */
const STEP_OF: Record<string, Step> = {
  database: "database",
  host: "database",
  name: "database",
  user: "database",
  key: "database",
  listen: "server",
  public_url: "server",
  folder: "server",
};

export function SetupApp() {
  const t = useTexts();
  const word = useIssues();
  const [start, setStart] = useState<api.Start | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [done, setDone] = useState<api.Installed | null>(null);

  useEffect(() => {
    api.getStart().then(setStart, (error) => setFailure(Object.values(word(asFailure(error)))[0] ?? ""));
    // Once: the texts change with the language, the answer does not.
  }, []);

  const labels = useMemo(() => ({ drawer: { close: t("close") } }), [t]);
  return (
    <LabelsProvider value={labels}>
      <div className="g-root app">
        <NavBar brand={<Brand />} label={t("nav.label")}>
          <div className="nav-end">
            <LanguageSelect />
          </div>
        </NavBar>
        <main className="page page--form">
          {failure !== null && <Notice kind="danger" title={failure} />}
          {start && !done && <Wizard start={start} onDone={setDone} />}
          {done && <Done done={done} />}
          {start && <p className="version muted">persuader-server {start.version}</p>}
        </main>
      </div>
    </LabelsProvider>
  );
}

function Wizard({ start, onDone }: { start: api.Start; onDone: (done: api.Installed) => void }) {
  const t = useTexts();
  const word = useIssues();
  const [draft, setDraft] = useState(() => newDraft(start));
  const [found, setFound] = useState<api.Found | null>(null);
  const [step, setStep] = useState<Step>("database");
  const [issues, setIssues] = useState<Issues>({});
  const [busy, setBusy] = useState(false);

  const steps: Step[] = joins(draft, found)
    ? ["database", "server", "summary"]
    : ["database", "server", "signIn", "more", "admin", "summary"];
  const position = steps.indexOf(step);

  const goTo = (next: Step) => {
    setIssues({});
    setStep(next);
    document.documentElement.scrollTop = 0;
  };
  const change = (change: Partial<Draft>) => {
    setIssues({});
    if (change.database) setFound(null);
    const shared = found?.installation?.shared;
    if (change.existing === "change" && shared) {
      const providers = { ...draft.providers };
      for (const { id, url, client_id } of shared.providers) providers[id] = { ...providers[id], url, client_id };
      const used = shared.providers.map(({ id }) => id);
      const main = MAIN.find((id) => used.includes(id)) ?? draft.main;
      change = { ...change, providers, main, more: used.filter((id) => !(MAIN as readonly string[]).includes(id)) };
    }
    setDraft((draft) => ({ ...draft, ...change }));
  };

  const checkDatabase = async () => {
    if (!found) {
      const answer = await api.lookAtDatabase(draft.database);
      setFound(answer);
      const url = answer.installation?.shared?.public_url;
      // A further server usually stands behind the same proxy. Without one, both need addresses of their own.
      const local = url && ["localhost", "127.0.0.1", "[::1]"].includes(new URL(url).hostname);
      setDraft((draft) => ({
        ...draft,
        existing: "join",
        publicUrl: url && (!local || draft.replace) ? url.replace(/\/$/, "") : draft.publicUrl,
      }));
      return;
    }
    if (found.installation && draft.existing === "separate") {
      const name = draft.database.kind === "oracle" ? "" : `${draft.database.name}_2`;
      return change({ database: { ...draft.database, name }, existing: "join" });
    }
    if (found.installation?.shared && !found.installation.key_known) await api.checkKey(draft.database, draft.key);
    goTo("server");
  };

  const checkServer = () => {
    const wrong: Issues = {};
    if (!/^https?:\/\/[^/?#\s]+\/?$/.test(draft.publicUrl.trim())) wrong.public_url = t("setup.issue.wrong_public_url");
    if (!/^(\d+(\.\d+){3}|\[[\da-f:]+\]):\d+$/i.test(draft.listen.trim())) wrong.listen = t("setup.issue.wrong_listen");
    if (!draft.folder.trim()) wrong.folder = t("setup.issue.required");
    if (Object.keys(wrong).length) return setIssues(wrong);
    goTo(steps[position + 1]!);
  };

  /** Asks all of them, so that every mistake is shown at once. */
  const checkProviders = async (ids: api.ProviderId[]) => {
    const wrong: Issues = {};
    const providers = { ...draft.providers };
    await Promise.all(
      ids.map(async (id) => {
        try {
          const { url } = await api.checkProvider(draft.providers[id], draft.publicUrl);
          providers[id] = { ...providers[id], url };
        } catch (error) {
          for (const [path, message] of Object.entries(word(asFailure(error)))) wrong[path && `${id}.${path}`] = message;
        }
      }),
    );
    setDraft((draft) => ({ ...draft, providers }));
    if (Object.keys(wrong).length) return setIssues(wrong);
    goTo(steps[position + 1]!);
  };

  const checkAdmin = async () => {
    const create = !found?.installation?.admin && !draft.adminExists && draft.main === "keycloak" && !draft.created;
    if (create) {
      await api.createKeycloakUser({ ...draft.user, url: draft.providers.keycloak.url });
      // The passwords are not needed any more.
      const user = { ...draft.user, admin_password: "", password: "" };
      setDraft((draft) => ({ ...draft, created: draft.user.username, user }));
    }
    goTo("summary");
  };

  const install = async () => {
    const joining = joins(draft, found);
    const { database, key, folder, replace, listen, publicUrl, name } = draft;
    const existing = found?.installation?.shared ? { key, change: !joining } : null;
    const providers = joining ? [] : chosenProviders(draft);
    onDone(await api.install({ database, existing, folder, replace, listen, public_url: publicUrl, name, providers }));
  };

  const next = async () => {
    setBusy(true);
    setIssues({});
    try {
      if (step === "database") await checkDatabase();
      else if (step === "server") checkServer();
      else if (step === "signIn") await checkProviders([draft.main]);
      else if (step === "more") await checkProviders(draft.more);
      else if (step === "admin") await checkAdmin();
      else await install();
    } catch (error) {
      const wrong = word(asFailure(error));
      const other = step === "summary" ? Object.keys(wrong).map((path) => STEP_OF[path]).find(Boolean) : undefined;
      if (other) setStep(other);
      setIssues(wrong);
    } finally {
      setBusy(false);
    }
  };

  const props: StepProps = { start, draft, found, issues, onChange: change };
  const general = issues[""] ?? issues.database;
  const label = step === "summary" ? t("setup.install") : step === "database" && !found ? t("setup.check") : t("setup.next");
  return (
    <>
      <header>
        <h1 className="title-1 heading">{t("setup.title")}</h1>
        <p className="muted">{t("setup.subtitle")}</p>
      </header>
      <Stepper steps={steps.map((id) => t(TITLES[id]))} current={position} disabled={busy} onSelect={(index) => goTo(steps[index]!)} />
      <Panel title={t(TITLES[step])} subtitle={t(SUBTITLES[step])}>
        <form
          className="stack"
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            void next();
          }}
        >
          {/* Fields do not change while they are checked. */}
          <fieldset className="stack bare" disabled={busy}>
            {step === "database" && <DatabaseStep {...props} />}
            {step === "server" && <ServerStep {...props} />}
            {step === "signIn" && <MainProviderStep {...props} />}
            {step === "more" && <MoreProvidersStep {...props} />}
            {step === "admin" && <AdminStep {...props} />}
            {step === "summary" && <SummaryStep {...props} onGoTo={(step) => goTo(step as Step)} />}
          </fieldset>
          {general && <Notice kind="danger" title={general} />}
          <div className="row row--end">
            {position > 0 && (
              <Button type="button" disabled={busy} onClick={() => goTo(steps[position - 1]!)}>
                {t("setup.back")}
              </Button>
            )}
            <Button type="submit" variant="primary" state={busy ? "loading" : undefined}>
              {busy ? t("setup.busy") : label}
            </Button>
          </div>
        </form>
      </Panel>
    </>
  );
}

function Done({ done }: { done: api.Installed }) {
  const t = useTexts();
  const program = /\s/.test(done.program) ? `"${done.program}"` : done.program;
  return (
    <Panel title={t("setup.done.title")} subtitle={done.folder}>
      <div className="stack">
        <Notice kind="ok" title={t("setup.done.running")} />
        <p className="written">{done.needs_admin ? t("setup.done.admin") : t("setup.done.open")}</p>
        <a className="g-btn g-btn--primary g-btn--lg link-button" href={done.url} target="_blank" rel="noreferrer">
          {done.needs_admin ? t("setup.done.signIn") : t("setup.done.openServer")}
        </a>
        <p className="written">{t("setup.done.start")}</p>
        <CodeBlock>{`cd "${done.folder}"\n${program}`}</CodeBlock>
        <p className="muted">{t("setup.done.key")}</p>
        {done.former && <p className="muted">{t("setup.done.former", { file: done.former })}</p>}
      </div>
    </Panel>
  );
}
