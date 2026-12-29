import { Badge, Button, CodeBlock, DataTable, Notice, Panel, Stat, StatGroup } from "@uxmichael/glut";
import { useState } from "react";
import { findUpdates, getSystem, type ApiFailure, type System, type Updates } from "../api";
import { asFailure, useFailureText, useLoaded } from "../hooks";
import { formatDate, useTexts } from "../i18n";
import { LOOKS } from "../kinds";

/** Shows servers, database and updates. An update is started on the server itself, not here. */
export function SystemPage() {
  const word = useFailureText();
  const { value: system, error } = useLoaded(getSystem);
  return (
    <div className="stack">
      {error && <Notice kind="danger" title={word(error)} />}
      {system && <Servers system={system} />}
      <UpdatesPanel />
    </div>
  );
}

function Servers({ system }: { system: System }) {
  const t = useTexts();
  const { version, database, tables, servers } = system;
  const newest = servers.map((server) => server.version).reduce(newer, version);
  const state = tables.newer
    ? t("system.tablesNewer")
    : tables.pending.length > 0
      ? t("system.tablesPending", { count: tables.pending.length })
      : t("system.tablesReady");
  return (
    <Panel kind={LOOKS.server} title={t("system.title")} subtitle={t("system.subtitle")}>
      <div className="stack">
        <StatGroup>
          <Stat small label={t("system.version")} value={version} />
          <Stat small label={t("system.database")} value={database} />
          <Stat small label={t("system.tables")} value={tables.current} note={state} />
        </StatGroup>
        {servers.some((server) => server.version !== newest) && (
          <Notice kind="warn" title={t("system.mixed")}>
            <p>{t("system.mixedHint", { version: newest })}</p>
          </Notice>
        )}
        <div className="scroll">
          <DataTable
            label={t("system.servers")}
            rows={servers}
            rowKey={(server) => server.id}
            columns={[
              { key: "name", header: t("system.server"), cell: (server) => <strong>{server.name}</strong> },
              {
                key: "version",
                header: t("system.serverVersion"),
                cell: (server) => (
                  <div className="row">
                    {server.version}
                    {server.version !== newest && <Badge state="incomplete">{t("system.old")}</Badge>}
                  </div>
                ),
              },
              { key: "started", header: t("system.started"), cell: (server) => formatDate(server.started_at) },
              { key: "seen", header: t("system.seen"), cell: (server) => formatDate(server.seen_at) },
            ]}
          />
        </div>
      </div>
    </Panel>
  );
}

function UpdatesPanel() {
  const t = useTexts();
  const word = useFailureText();
  const [updates, setUpdates] = useState<Updates | null>(null);
  const [failure, setFailure] = useState<ApiFailure | null>(null);
  const [checking, setChecking] = useState(false);

  const check = async () => {
    setChecking(true);
    setFailure(null);
    setUpdates(null);
    try {
      setUpdates(await findUpdates());
    } catch (error) {
      setFailure(asFailure(error));
    }
    setChecking(false);
  };
  const available = updates?.available;

  return (
    <Panel title={t("system.updates")} subtitle={t("system.updatesHint")}>
      <div className="stack">
        {failure && <Notice kind="danger" title={word(failure)} />}
        {updates && !available && <Notice kind="ok" title={t("system.newest")} />}
        {available && (
          <>
            <Notice kind="info" title={t("system.available", { version: available.version })}>
              <p>{t("system.how")}</p>
            </Notice>
            <CodeBlock>persuader-server update</CodeBlock>
            <p className="muted">{t("system.changes", { url: available.url })}</p>
          </>
        )}
        <div className="row">
          <Button variant="primary" state={checking ? "loading" : failure ? "error" : undefined} onClick={() => void check()}>
            {checking ? t("system.checking") : failure ? t("retry") : t("system.check")}
          </Button>
        </div>
      </div>
    </Panel>
  );
}

/** The higher one of two versions. A beta comes before its release. */
function newer(first: string, second: string): string {
  const [a = "", betaA] = first.split(/-(.*)/);
  const [b = "", betaB] = second.split(/-(.*)/);
  const order =
    a.localeCompare(b, "en", { numeric: true }) ||
    Number(betaA === undefined) - Number(betaB === undefined) ||
    (betaA ?? "").localeCompare(betaB ?? "", "en", { numeric: true });
  return order >= 0 ? first : second;
}
