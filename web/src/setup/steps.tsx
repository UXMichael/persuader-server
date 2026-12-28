import { Badge, Button, Checkbox, CodeBlock, Entry, EntryList, Field, Notice, Radio, Segment, Select } from "@uxmichael/glut";
import type { ReactNode } from "react";
import { useTexts, type Key } from "../i18n";
import type { DatabaseKind, Found, ProviderId, Start } from "./api";
import { TextField, type Issues } from "./fields";
import { callbackOf, chosenProviders, DATABASES, joins, LABELS, MAIN, MORE, PORTS, withReplace, type Draft } from "./state";

export interface StepProps {
  start: Start;
  draft: Draft;
  found: Found | null;
  issues: Issues;
  onChange: (change: Partial<Draft>) => void;
}

function Choices({ legend, children }: { legend: string; children: ReactNode }) {
  return (
    <fieldset className="choices">
      <legend>{legend}</legend>
      {children}
    </fieldset>
  );
}

export function DatabaseStep({ start, draft, found, issues, onChange }: StepProps) {
  const t = useTexts();
  const { database } = draft;
  const set = (change: Partial<typeof database>) => onChange({ database: { ...database, ...change } });
  return (
    <>
      {start.existing && (
        <>
          <Notice kind="info" title={t("setup.folder.exists")}>
            <p>{start.folder}</p>
          </Notice>
          <Choices legend={t("setup.folder.question")}>
            <Radio name="replace" checked={!draft.replace} onChange={() => onChange(withReplace(draft, start, false))}>
              {t("setup.folder.separate")}
            </Radio>
            <Radio name="replace" checked={draft.replace} onChange={() => onChange(withReplace(draft, start, true))}>
              {t("setup.folder.replace")}
            </Radio>
          </Choices>
        </>
      )}
      <Field label={t("setup.database.kind")}>
        {(control) => (
          <Select
            {...control}
            value={database.kind}
            onChange={(event) => {
              const kind = event.target.value as DatabaseKind;
              set({ kind, port: PORTS[kind], secure: kind === "mssql" });
            }}
          >
            {Object.entries(DATABASES).map(([kind, label]) => (
              <option key={kind} value={kind}>
                {label}
              </option>
            ))}
          </Select>
        )}
      </Field>
      <div className="columns columns--wide-first">
        <TextField label={t("setup.database.host")} error={issues.host} value={database.host} onChange={(host) => set({ host })} />
        <TextField
          label={t("setup.database.port")}
          type="number"
          error={issues.port}
          value={String(database.port || "")}
          onChange={(port) => set({ port: Math.min(65535, Math.max(0, Number(port) || 0)) })}
        />
      </div>
      <TextField
        label={database.kind === "oracle" ? t("setup.database.service") : t("setup.database.name")}
        hint={database.kind === "oracle" ? t("setup.database.oracleHint") : t("setup.database.nameHint")}
        error={issues.name}
        value={database.name}
        onChange={(name) => set({ name })}
      />
      <div className="columns">
        <TextField label={t("setup.database.user")} error={issues.user} value={database.user} onChange={(user) => set({ user })} />
        <TextField
          label={t("setup.database.password")}
          type="password"
          hint={draft.replace ? t("setup.database.passwordKept") : undefined}
          error={issues.password}
          value={database.password}
          onChange={(password) => set({ password })}
        />
      </div>
      <Checkbox checked={database.secure} onChange={(event) => set({ secure: event.target.checked })}>
        {t("setup.database.secure")}
      </Checkbox>
      {found && <FoundDatabase found={found} draft={draft} issues={issues} onChange={onChange} />}
    </>
  );
}

/** What the connection has shown, and what to do with an installation that is there already. */
function FoundDatabase({ found, draft, issues, onChange }: Pick<StepProps, "draft" | "issues" | "onChange"> & { found: Found }) {
  const t = useTexts();
  const installation = found.installation;
  if (!installation) {
    const text = found.state === "missing" ? t("setup.found.missing") : t("setup.found.empty");
    return <Notice kind="ok" title={t("setup.found.connected", { database: found.label })}><p>{text}</p></Notice>;
  }
  const { shared, servers, users } = installation;
  return (
    <>
      <Notice kind="warn" title={t("setup.found.installed")}>
        <p>{t("setup.found.users", { count: users })}</p>
        <p>{servers.length ? t("setup.found.servers", { names: servers.join(", ") }) : t("setup.found.noServers")}</p>
        {shared && (
          <p>
            {t("setup.found.shared", {
              url: shared.public_url,
              providers: shared.providers.map(({ id }) => LABELS[id]).join(", "),
            })}
          </p>
        )}
        {found.newer && <p>{t("setup.found.newer")}</p>}
      </Notice>
      <Choices legend={t("setup.found.question")}>
        <Radio name="existing" checked={draft.existing === "join"} onChange={() => onChange({ existing: "join" })}>
          {t("setup.found.join")}
        </Radio>
        <Radio name="existing" checked={draft.existing === "separate"} onChange={() => onChange({ existing: "separate" })}>
          {t("setup.found.separate")}
        </Radio>
        {shared && (
          <Radio name="existing" checked={draft.existing === "change"} onChange={() => onChange({ existing: "change" })}>
            {t("setup.found.change")}
          </Radio>
        )}
      </Choices>
      {draft.existing === "separate" && <Notice kind="info" title={t("setup.found.separateHint")} />}
      {draft.existing !== "separate" && !shared && <Notice kind="info" title={t("setup.found.notShared")} />}
      {draft.existing !== "separate" && shared && !installation.key_known && (
        <TextField
          label={t("setup.found.key")}
          hint={t("setup.found.keyHint")}
          type="password"
          error={issues.key}
          value={draft.key}
          onChange={(key) => onChange({ key })}
        />
      )}
    </>
  );
}

export function ServerStep({ draft, found, issues, onChange }: StepProps) {
  const t = useTexts();
  const shared = found?.installation?.shared;
  return (
    <>
      <TextField
        label={t("setup.server.publicUrl")}
        hint={joins(draft, found) ? t("setup.server.publicUrlShared", { url: shared?.public_url }) : t("setup.server.publicUrlHint")}
        code
        error={issues.public_url}
        value={draft.publicUrl}
        onChange={(publicUrl) => onChange({ publicUrl })}
      />
      <TextField
        label={t("setup.server.listen")}
        hint={t("setup.server.listenHint")}
        code
        error={issues.listen}
        value={draft.listen}
        onChange={(listen) => onChange({ listen })}
      />
      <TextField
        label={t("setup.server.name")}
        hint={t("setup.server.nameHint")}
        value={draft.name}
        onChange={(name) => onChange({ name })}
      />
      {draft.replace ? (
        <Notice kind="info" title={t("setup.server.replaced")}>
          <p>{draft.folder}</p>
        </Notice>
      ) : (
        <TextField
          label={t("setup.server.folder")}
          hint={t("setup.server.folderHint")}
          code
          error={issues.folder}
          value={draft.folder}
          onChange={(folder) => onChange({ folder })}
        />
      )}
    </>
  );
}

const HINTS: Record<ProviderId, Key> = {
  keycloak: "setup.provider.keycloak",
  entra: "setup.provider.entra",
  github: "setup.provider.github",
  gitlab: "setup.provider.gitlab",
  google: "setup.provider.google",
};
const REGISTER: Partial<Record<ProviderId, string>> = {
  entra: "https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade",
  github: "https://github.com/settings/developers",
  gitlab: "https://gitlab.com/-/user_settings/applications",
  google: "https://console.cloud.google.com/apis/credentials",
};

function ProviderForm({ id, draft, issues, onChange }: Pick<StepProps, "draft" | "issues" | "onChange"> & { id: ProviderId }) {
  const t = useTexts();
  const provider = draft.providers[id];
  const set = (change: Partial<typeof provider>) =>
    onChange({ providers: { ...draft.providers, [id]: { ...provider, ...change } } });
  const register = REGISTER[id];
  return (
    <div className="stack">
      <p className="muted">
        {t(HINTS[id])}{" "}
        {register && (
          <a className="document-link" href={register} target="_blank" rel="noreferrer">
            {t("setup.provider.register", { provider: LABELS[id] })}
          </a>
        )}
      </p>
      <div>
        <span className="field-name">{t("setup.provider.callback")}</span>
        <CodeBlock>{callbackOf(draft.publicUrl, id)}</CodeBlock>
      </div>
      <TextField
        label={id === "entra" ? t("setup.provider.tenant") : id === "keycloak" ? t("setup.provider.realm") : t("setup.provider.url")}
        hint={id === "entra" ? t("setup.provider.tenantHint") : id === "keycloak" ? t("setup.provider.realmHint") : undefined}
        code
        error={issues[`${id}.url`]}
        value={provider.url}
        onChange={(url) => set({ url })}
      />
      <div className="columns">
        <TextField
          label={t("setup.provider.clientId")}
          code
          error={issues[`${id}.client_id`]}
          value={provider.client_id}
          onChange={(client_id) => set({ client_id })}
        />
        <TextField
          label={t("setup.provider.clientSecret")}
          type="password"
          error={issues[`${id}.client_secret`]}
          value={provider.client_secret}
          onChange={(client_secret) => set({ client_secret })}
        />
      </div>
    </div>
  );
}

export function MainProviderStep({ draft, issues, onChange }: StepProps) {
  const t = useTexts();
  return (
    <>
      <Segment
        label={t("setup.step.signIn")}
        options={MAIN.map((value) => ({ value, label: LABELS[value] }))}
        value={draft.main}
        onChange={(main) => onChange({ main })}
      />
      <ProviderForm id={draft.main} draft={draft} issues={issues} onChange={onChange} />
    </>
  );
}

export function MoreProvidersStep({ draft, issues, onChange }: StepProps) {
  return MORE.map((id) => {
    const chosen = draft.more.includes(id);
    const more = chosen ? draft.more.filter((other) => other !== id) : [...draft.more, id];
    return (
      <div key={id} className="stack">
        <Checkbox checked={chosen} onChange={() => onChange({ more })}>
          {LABELS[id]}
        </Checkbox>
        {chosen && <ProviderForm id={id} draft={draft} issues={issues} onChange={onChange} />}
      </div>
    );
  });
}

export function AdminStep({ draft, found, issues, onChange }: StepProps) {
  const t = useTexts();
  const set = (change: Partial<Draft["user"]>) => onChange({ user: { ...draft.user, ...change } });
  const provider = LABELS[draft.main];
  if (found?.installation?.admin) return <Notice kind="ok" title={t("setup.admin.there")} />;
  return (
    <>
      <p className="written">{t("setup.admin.intro", { provider })}</p>
      <Choices legend={t("setup.admin.question", { provider })}>
        <Radio name="admin" checked={draft.adminExists} onChange={() => onChange({ adminExists: true })}>
          {t("setup.admin.exists")}
        </Radio>
        <Radio name="admin" checked={!draft.adminExists} onChange={() => onChange({ adminExists: false })}>
          {t("setup.admin.create")}
        </Radio>
      </Choices>
      {!draft.adminExists && draft.main === "entra" && (
        <Notice kind="info" title={t("setup.admin.entra")}>
          <p>
            {t("setup.admin.entraHint")}{" "}
            <a className="document-link" href="https://entra.microsoft.com/#view/Microsoft_AAD_UsersAndTenants/UserManagementMenuBlade/~/AllUsers" target="_blank" rel="noreferrer">
              {t("setup.admin.entraLink")}
            </a>
          </p>
        </Notice>
      )}
      {!draft.adminExists && draft.main === "keycloak" && draft.created && (
        <Notice kind="ok" title={t("setup.admin.created", { user: draft.created })} />
      )}
      {!draft.adminExists && draft.main === "keycloak" && !draft.created && (
        <>
          <div className="columns">
            <TextField label={t("setup.admin.firstName")} error={issues.first_name} value={draft.user.first_name} onChange={(first_name) => set({ first_name })} />
            <TextField label={t("setup.admin.lastName")} error={issues.last_name} value={draft.user.last_name} onChange={(last_name) => set({ last_name })} />
            <TextField label={t("setup.admin.username")} error={issues.username} value={draft.user.username} onChange={(username) => set({ username })} />
            <TextField label={t("setup.admin.email")} type="email" error={issues.email} value={draft.user.email} onChange={(email) => set({ email })} />
          </div>
          <TextField label={t("setup.admin.password")} type="password" error={issues.password} value={draft.user.password} onChange={(password) => set({ password })} />
          <Notice kind="info" title={t("setup.admin.keycloakAdmin")}>
            <p>{t("setup.admin.keycloakAdminHint")}</p>
          </Notice>
          <div className="columns">
            <TextField label={t("setup.admin.adminName")} error={issues.admin} value={draft.user.admin} onChange={(admin) => set({ admin })} />
            <TextField label={t("setup.admin.adminPassword")} type="password" error={issues.admin_password} value={draft.user.admin_password} onChange={(admin_password) => set({ admin_password })} />
          </div>
        </>
      )}
    </>
  );
}

export function SummaryStep({ draft, found, issues, onGoTo }: StepProps & { onGoTo: (step: string) => void }) {
  const t = useTexts();
  const { database } = draft;
  const joining = joins(draft, found);
  const providers = joining
    ? (found?.installation?.shared?.providers.map(({ id }) => id) ?? [])
    : chosenProviders(draft).map(({ id }) => id);
  const change = (step: string) => (
    <Button small onClick={() => onGoTo(step)}>
      {t("setup.summary.change")}
    </Button>
  );
  return (
    <>
      {issues.start && (
        <Notice kind="danger" title={t("setup.summary.startFailed")}>
          <p>{issues.start}</p>
          <p>{t("setup.summary.startFailedHint")}</p>
        </Notice>
      )}
      <EntryList aria-label={t("setup.step.summary")}>
        <Entry
          title={t("setup.step.database")}
          meta={`${DATABASES[database.kind]}, ${database.host}:${database.port}/${database.name}`}
          badges={
            found?.installation ? <Badge tone="warn">{t("setup.summary.further")}</Badge> : <Badge tone="ok">{t("setup.summary.new")}</Badge>
          }
          actions={change("database")}
        />
        <Entry
          title={t("setup.step.server")}
          meta={draft.publicUrl}
          description={t("setup.summary.server", { listen: draft.listen, folder: draft.folder })}
          actions={change("server")}
        />
        <Entry
          title={t("setup.step.signIn")}
          meta={providers.map((id) => LABELS[id]).join(", ")}
          description={joining ? t("setup.summary.takenOver") : undefined}
          actions={joining ? undefined : change("signIn")}
        />
      </EntryList>
      <p className="muted">{t("setup.summary.what")}</p>
    </>
  );
}
