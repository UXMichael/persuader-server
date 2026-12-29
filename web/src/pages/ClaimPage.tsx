import { Button, Notice, Panel } from "@uxmichael/glut";
import { useState } from "react";
import { claimAdmin, type Me } from "../api";
import { LOADING } from "../files";
import { asFailure, navigate, useFailureText } from "../hooks";
import { useTexts } from "../i18n";

const TOKEN = "admin-claim";
export const CLAIM_PATH = "/claim-admin";

/**
 * Keeps the token of the link that `persuader-server setup` shows while the browser is at the sign-in provider. It
 * is behind `#`, so the server never sees it before it counts.
 */
export function takeClaim() {
  if (window.location.pathname !== CLAIM_PATH || !window.location.hash) return;
  sessionStorage.setItem(TOKEN, window.location.hash.slice(1));
  window.history.replaceState(null, "", CLAIM_PATH);
}

export const hasClaim = () => sessionStorage.getItem(TOKEN) !== null;

/** Asks before the signed-in account becomes the first administrator: it may be the wrong one. */
export function ClaimPage({ me, onDone, onLeave }: { me: Me; onDone: () => void; onLeave: () => void }) {
  const t = useTexts();
  const word = useFailureText();
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const close = () => {
    sessionStorage.removeItem(TOKEN);
    navigate("/", { replace: true });
    onDone();
  };
  const claim = async () => {
    setBusy(true);
    try {
      await claimAdmin(sessionStorage.getItem(TOKEN) ?? "");
      close();
    } catch (thrown) {
      const failure = asFailure(thrown);
      setError(failure.message === "claim_expired" ? t("claim.expired") : word(failure));
      setBusy(false);
    }
  };
  const account = [me.name, me.email ?? me.identities[0]?.login].filter(Boolean).join(", ");
  return (
    <Panel title={t("claim.title")} className="page--narrow">
      <div className="stack">
        {error ? <Notice kind="danger" title={error} /> : <p className="written">{t("claim.question", { account })}</p>}
      </div>
      <div className="row row--end">
        {error ? (
          <Button onClick={close}>{t("claim.close")}</Button>
        ) : (
          <>
            <Button disabled={busy} onClick={onLeave}>
              {t("claim.other")}
            </Button>
            <Button variant="primary" {...(busy && LOADING)} onClick={claim}>
              {busy ? t("saving") : t("claim.confirm")}
            </Button>
          </>
        )}
      </div>
    </Panel>
  );
}
