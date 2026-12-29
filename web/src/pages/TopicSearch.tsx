import { Badge, Button, Entry, EntryList, Input, Notice } from "@uxmichael/glut";
import { useState, type FormEvent } from "react";
import { searchKnowledge, type ApiFailure, type FoundPassage } from "../api";
import { LOADING } from "../files";
import { asFailure, useFailureText } from "../hooks";
import { useTexts } from "../i18n";

/** Shows what a client would get from this topic. */
export function TopicSearch({ topicKey }: { topicKey: string }) {
  const t = useTexts();
  const word = useFailureText();
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<{ semantic: boolean; passages: FoundPassage[] } | null>(null);
  const [failure, setFailure] = useState<ApiFailure | null>(null);
  const [searching, setSearching] = useState(false);

  const search = async (event: FormEvent) => {
    event.preventDefault();
    setSearching(true);
    setFailure(null);
    try {
      setFound(await searchKnowledge([topicKey], query));
    } catch (error) {
      setFound(null);
      setFailure(asFailure(error));
    }
    setSearching(false);
  };

  return (
    <div className="stack">
      <form className="row search" role="search" onSubmit={(event) => void search(event)}>
        <Input
          type="search"
          required
          maxLength={2000}
          aria-label={t("knowledge.search.label")}
          placeholder={t("knowledge.search.label")}
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <Button type="submit" variant="primary" {...(searching ? LOADING : { disabled: query.trim() === "" })}>
          {searching ? t("knowledge.search.searching") : t("knowledge.search.go")}
        </Button>
      </form>
      {failure && <Notice kind="danger" title={word(failure)} />}
      {found && (
        <p className="muted" role="status">
          {found.passages.length === 0 && `${t("knowledge.search.nothing")} `}
          {found.semantic ? t("knowledge.search.byMeaning") : t("knowledge.search.byKeywords")}
        </p>
      )}
      {!!found?.passages.length && (
        <EntryList aria-label={t("knowledge.tab.search")}>
          {found.passages.map((passage, index) => (
            <Entry
              key={index}
              title={passage.title}
              meta={
                passage.line > 0
                  ? `${passage.document}, ${t("knowledge.search.line", { line: passage.line })}`
                  : passage.document
              }
              badges={
                passage.similarity !== null && (
                  <Badge outline>
                    {t("knowledge.search.similarity", { percent: Math.round(Math.max(0, passage.similarity) * 100) })}
                  </Badge>
                )
              }
            >
              <p className="written">{passage.text}</p>
            </Entry>
          ))}
        </EntryList>
      )}
    </div>
  );
}
