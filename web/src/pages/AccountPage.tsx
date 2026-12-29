import { Badge, Button, Entry, EntryList, Notice, Panel } from "@uxmichael/glut";
import { useState } from "react";
import {
  endSession,
  goTo,
  isDesktop,
  linkUrl,
  listSessions,
  openInBrowser,
  type ApiFailure,
  type Me,
  type Provider,
} from "../api";
import { asFailure, useFailureText, useLoaded } from "../hooks";
import { formatDate, useTexts } from "../i18n";
import { LOOKS } from "../kinds";

export function AccountPage({ me, providers }: { me: Me; providers: Provider[] }) {
  const t = useTexts();
  const word = useFailureText();
  const sessions = useLoaded(listSessions);
  const [failure, setFailure] = useState<ApiFailure | null>(null);
  const run = (action: Promise<unknown>) => {
    setFailure(null);
    action.catch((error) => setFailure(asFailure(error)));
  };
  const labelOf = (id: string) => providers.find((provider) => provider.id === id)?.label ?? id;
  const open = providers.filter(({ id, ready }) => ready && !me.identities.some(({ provider }) => provider === id));
  const shown = failure ?? sessions.error;

  return (
    <div className="stack">
      {shown && <Notice kind="danger" title={word(shown)} />}
      <Panel kind={LOOKS.person} title={t("account.title")} subtitle={[me.name, me.email].filter(Boolean).join(" · ")}>
        <EntryList aria-label={t("account.identities")}>
          {me.identities.map(({ provider, login }) => (
            <Entry
              key={`${provider} ${login}`}
              kind={LOOKS.provider}
              title={labelOf(provider)}
              meta={login}
              badges={<Badge state="done">{t("account.linked")}</Badge>}
            />
          ))}
          {!isDesktop &&
            open.map(({ id, label }) => (
              <Entry
                key={id}
                kind={LOOKS.provider}
                title={label}
                description={t("account.linkHint", { provider: label })}
                actions={
                  <Button small onClick={() => run(linkUrl(id).then(goTo))}>
                    {t("account.link", { provider: label })}
                  </Button>
                }
              />
            ))}
        </EntryList>
        {isDesktop && open.length > 0 && (
          <div className="row row--end">
            <Button small onClick={() => run(openInBrowser("/account"))}>
              {t("account.linkInBrowser")}
            </Button>
          </div>
        )}
      </Panel>
      <Panel title={t("account.sessions")} subtitle={t("account.sessionsHint")}>
        <EntryList aria-label={t("account.sessions")}>
          {sessions.value?.map((session) => (
            <Entry
              key={session.id}
              title={session.name}
              badges={
                session.id === me.session ? (
                  <Badge tone="brand">{t("account.current")}</Badge>
                ) : (
                  <Badge outline>{t(`account.kind.${session.kind}`)}</Badge>
                )
              }
              description={t("account.sessionDates", {
                used: formatDate(session.last_used_at),
                expires: formatDate(session.expires_at),
              })}
              actions={
                session.id !== me.session && (
                  <Button
                    small
                    variant="ghost"
                    purpose="remove"
                    aria-label={t("account.endNamed", { name: session.name })}
                    onClick={() => run(endSession(session.id).then(sessions.reload))}
                  >
                    {t("account.end")}
                  </Button>
                )
              }
            />
          ))}
        </EntryList>
      </Panel>
    </div>
  );
}
