// The first page of the desktop app: which server, and signing in there through the browser.
import { Badge, Button, Entry, EntryList, Field, Input, Notice, Panel } from "@uxmichael/glut";
import { useState, type FormEvent } from "react";
import { cancelConnect, chooseServer, connectServer, forgetServer, listServers } from "../api";
import { useLoaded } from "../hooks";
import { useTexts } from "../i18n";
import { LOOKS } from "../kinds";

export function ServerPage({ onConnected }: { onConnected: () => void }) {
  const t = useTexts();
  const servers = useLoaded(listServers);
  const [url, setUrl] = useState("");
  const [waiting, setWaiting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const connect = async (address: string) => {
    setWaiting(true);
    setError(null);
    try {
      chooseServer(await connectServer(address));
      onConnected();
    } catch (reason) {
      if (String(reason) !== "cancelled") setError(String(reason));
    } finally {
      setWaiting(false);
    }
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    void connect(url);
  };
  const open = (address: string) => {
    chooseServer(address);
    onConnected();
  };

  if (waiting) {
    return (
      <Panel title={t("server.waiting")}>
        <Notice kind="info" title={t("server.waitingHint")} />
        <div className="row row--end">
          <Button onClick={() => void cancelConnect()}>{t("cancel")}</Button>
        </div>
      </Panel>
    );
  }
  return (
    <Panel kind={LOOKS.server} title={t("server.title")} subtitle={t("server.subtitle")}>
      <div className="stack">
        {error && (
          <Notice kind="danger" title={t("server.failed")}>
            <p>{error}</p>
          </Notice>
        )}
        <form className="stack" onSubmit={submit}>
          <Field label={t("server.url")} hint={t("server.urlHint")}>
            {(control) => (
              <Input
                {...control}
                autoFocus
                required
                placeholder="https://persuader.example.com"
                value={url}
                onChange={(event) => setUrl(event.target.value)}
              />
            )}
          </Field>
          <div className="row row--end">
            <Button type="submit" variant="primary">
              {t("server.connect")}
            </Button>
          </div>
        </form>
        {!!servers.value?.length && (
          <EntryList aria-label={t("server.known")}>
            {servers.value.map(([address, signedIn]) => (
              <Entry
                key={address}
                kind={LOOKS.server}
                title={new URL(address).host}
                badges={signedIn && <Badge state="done">{t("server.signedIn")}</Badge>}
                actions={
                  <>
                    <Button small onClick={() => void connect(address)}>
                      {t("server.signInAgain")}
                    </Button>
                    {signedIn && (
                      <Button small variant="primary" onClick={() => open(address)}>
                        {t("server.open")}
                      </Button>
                    )}
                    <Button
                      small
                      variant="ghost"
                      purpose="remove"
                      onClick={() => void forgetServer(address).then(servers.reload)}
                    >
                      {t("server.forget")}
                    </Button>
                  </>
                }
              />
            ))}
          </EntryList>
        )}
      </div>
    </Panel>
  );
}
