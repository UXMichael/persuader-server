import { Button, Notice, Panel } from "@uxmichael/glut";
import { goTo, loginUrl, type Provider } from "../api";
import { useAddress } from "../hooks";
import { useTexts, type Key } from "../i18n";
import { hasClaim } from "./ClaimPage";

const ERRORS: Record<string, Key> = {
  login_expired: "login.error.login_expired",
  login_cancelled: "login.error.login_cancelled",
  provider_not_ready: "login.error.provider_not_ready",
  blocked: "login.error.blocked",
};

export function LoginPage({ providers }: { providers: Provider[] }) {
  const t = useTexts();
  const address = useAddress();
  const error = address.searchParams.get("login_error");
  // The page that was asked for, such as the one that connects a tool.
  const returnTo = error ? "/" : address.pathname + address.search;
  const missing = providers.filter((provider) => !provider.ready);
  return (
    <Panel title={t("login.title")} subtitle={t("login.subtitle")}>
      <div className="stack">
        {error && <Notice kind="danger" title={t(ERRORS[error] ?? "login.error.login_failed")} />}
        {address.pathname === "/connect" && !error && <Notice kind="info" title={t("login.forTool")} />}
        {hasClaim() && <Notice kind="info" title={t("claim.signIn")} />}
        {providers.map(({ id, label, ready }) => (
          <Button key={id} size="lg" disabled={!ready} onClick={() => goTo(loginUrl(id, returnTo))}>
            {t("login.with", { provider: label })}
          </Button>
        ))}
        {providers.length === 0 && <Notice kind="warn" title={t("login.none")} />}
        {missing.length > 0 && (
          <p className="muted">{t("login.missing", { providers: missing.map(({ label }) => label).join(", ") })}</p>
        )}
      </div>
    </Panel>
  );
}
