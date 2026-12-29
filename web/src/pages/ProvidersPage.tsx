import { Badge, CodeBlock, Entry, EntryList, Notice, Panel } from "@uxmichael/glut";
import { listProviders } from "../api";
import { useFailureText, useLoaded } from "../hooks";
import { useTexts } from "../i18n";
import { LOOKS } from "../kinds";

/** Where each provider stands and what to enter there. The values themselves are options of the server. */
export function ProvidersPage() {
  const t = useTexts();
  const word = useFailureText();
  const { value: providers, error } = useLoaded(listProviders);
  return (
    <Panel kind={LOOKS.provider} title={t("providers.title")} subtitle={t("providers.subtitle")}>
      {error && <Notice kind="danger" title={word(error)} />}
      <EntryList aria-label={t("providers.title")}>
        {providers?.map(({ id, label, url, callback, ready }) => (
          <Entry
            key={id}
            kind={LOOKS.provider}
            title={label}
            meta={url}
            badges={ready ? <Badge state="done">{t("providers.ready")}</Badge> : <Badge state="incomplete">{t("providers.open")}</Badge>}
            description={ready ? t("providers.callback") : t("providers.setup", { variable: `PERSUADER_SERVER_${id.toUpperCase()}` })}
          >
            <CodeBlock>{callback}</CodeBlock>
          </Entry>
        ))}
      </EntryList>
    </Panel>
  );
}
