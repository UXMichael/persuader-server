import { Approval, Badge, Button, DataTable, Notice, PlusIcon } from "@uxmichael/glut";
import { useCallback, useEffect, useRef, useState } from "react";
import { addDocument, deleteDocument, documentUrl, isDesktop, listDocuments, type Topic, type TopicDocument } from "../api";
import { asFailure, useFailureText, useLoaded } from "../hooks";
import { formatBytes, formatDate, useTexts } from "../i18n";

const MAX_BYTES = 20 * 1024 * 1024;
/** While the server prepares documents. */
const REFRESH = 5_000;

const toBase64 = (file: File) =>
  new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    // data:<type>;base64,<content>
    reader.onload = () => resolve((reader.result as string).split(",")[1] ?? "");
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });

export function TopicDocuments(props: { topic: Topic; semantic: boolean; onChanged: () => void }) {
  const { topic, semantic, onChanged } = props;
  const t = useTexts();
  const word = useFailureText();
  const { value: documents, error, reload } = useLoaded(useCallback(() => listDocuments(topic.key), [topic.key]));
  const [adding, setAdding] = useState<string | null>(null);
  const [problems, setProblems] = useState<string[]>([]);
  const [deleting, setDeleting] = useState<TopicDocument | null>(null);
  const files = useRef<HTMLInputElement>(null);

  const waiting = semantic && !!documents?.some((document) => !document.embedded);
  useEffect(() => {
    if (!waiting) return;
    const timer = setInterval(reload, REFRESH);
    return () => clearInterval(timer);
  }, [waiting, reload]);

  const attempt = async (name: string, action: () => Promise<unknown>) => {
    try {
      await action();
    } catch (error) {
      const failure = asFailure(error);
      setProblems((problems) => [...problems, `${name}: ${failure.issues[0]?.message ?? word(failure)}`]);
    }
  };
  // One after the other, so that many files do not fill the memory of the server.
  const add = async (chosen: File[]) => {
    setProblems([]);
    for (const file of chosen) {
      setAdding(file.name);
      if (file.size > MAX_BYTES) {
        setProblems((problems) => [...problems, `${file.name}: ${t("knowledge.document.tooLarge")}`]);
      } else {
        await attempt(file.name, async () => addDocument(topic.key, file.name, await toBase64(file)));
      }
    }
    setAdding(null);
    reload();
    onChanged();
  };
  const remove = async (document: TopicDocument) => {
    setProblems([]);
    await attempt(document.name, () => deleteDocument(topic.key, document.id));
    reload();
    onChanged();
  };
  const state = (document: TopicDocument) => {
    if (!semantic) return <Badge>{t("knowledge.document.keywords")}</Badge>;
    if (document.embedded) return <Badge tone="ok">{t("knowledge.document.ready")}</Badge>;
    if (document.failed) return <Badge tone="danger">{t("knowledge.document.failed")}</Badge>;
    return <Badge tone="warn">{t("knowledge.document.waiting")}</Badge>;
  };

  return (
    <div className="stack">
      {error && <Notice kind="danger" title={word(error)} />}
      {problems.length > 0 && (
        <Notice kind="danger" title={t("failure.invalid")}>
          <ul className="issues">
            {problems.map((problem, index) => (
              <li key={index}>{problem}</li>
            ))}
          </ul>
        </Notice>
      )}
      {topic.can_edit && (
        <div className="row">
          <input
            ref={files}
            type="file"
            multiple
            hidden
            aria-label={t("knowledge.document.add")}
            onChange={(event) => {
              const chosen = [...(event.target.files ?? [])];
              // The same file can be chosen again.
              event.target.value = "";
              void add(chosen);
            }}
          />
          <Button
            variant="primary"
            purpose="start"
            icon={<PlusIcon />}
            disabled={adding !== null} onClick={() => files.current?.click()}>
            {t("knowledge.document.add")}
          </Button>
          <span className="muted" role="status">
            {adding ? t("knowledge.document.adding", { name: adding }) : t("knowledge.document.hint")}
          </span>
        </div>
      )}
      {deleting && (
        <Approval
          key={deleting.id}
          label={t("knowledge.document.delete")}
          title={t("knowledge.document.deleteQuestion", { name: deleting.name })}
          actions={[
            { id: "delete", label: t("knowledge.document.delete"), variant: "danger" },
            { id: "cancel", label: t("cancel") },
          ]}
          onDecide={(answer) => {
            if (answer === "delete") void remove(deleting);
            setDeleting(null);
          }}
        />
      )}
      <div className="scroll">
        <DataTable
          label={t("knowledge.tab.documents")}
          rows={documents ?? []}
          rowKey={(document) => document.id}
          empty={documents && <span className="muted">{t("knowledge.document.none")}</span>}
          columns={[
            {
              key: "name",
              header: t("knowledge.document.name"),
              cell: ({ id, name }) =>
                isDesktop ? (
                  <strong>{name}</strong>
                ) : (
                  <a
                    className="document-link"
                    href={documentUrl(topic.key, id)}
                    download
                    title={t("knowledge.document.download")}
                  >
                    {name}
                  </a>
                ),
            },
            { key: "state", header: t("knowledge.document.state"), cell: state },
            {
              key: "passages",
              header: t("knowledge.document.passages"),
              numeric: true,
              cell: (document) => document.passages,
            },
            {
              key: "size",
              header: t("knowledge.document.size"),
              numeric: true,
              cell: (document) => formatBytes(document.bytes),
            },
            {
              key: "added",
              header: t("knowledge.document.added"),
              cell: (document) => formatDate(document.created_at),
            },
            ...(topic.can_edit
              ? [
                  {
                    key: "actions",
                    header: t("knowledge.document.actions"),
                    cell: (document: TopicDocument) => (
                      <Button
                        small
                        variant="ghost"
                        purpose="remove"
                        aria-label={`${t("knowledge.document.delete")}: ${document.name}`}
                        onClick={() => setDeleting(document)}
                      >
                        {t("knowledge.document.delete")}
                      </Button>
                    ),
                  },
                ]
              : []),
          ]}
        />
      </div>
    </div>
  );
}
