import { Field, Input } from "@uxmichael/glut";
import type { ReactNode } from "react";
import { ApiFailure } from "../api";
import { useFailureText } from "../hooks";
import { useTexts, type Key } from "../i18n";

/** What is wrong, by the name of the field. */
export type Issues = Record<string, string>;

const ISSUES: Record<string, Key> = {
  required: "setup.issue.required",
  wrong_host: "setup.issue.wrong_host",
  wrong_key: "setup.issue.wrong_key",
  wrong_url: "setup.issue.wrong_url",
  wrong_public_url: "setup.issue.wrong_public_url",
  wrong_listen: "setup.issue.wrong_listen",
  wrong_tenant: "setup.issue.wrong_tenant",
  wrong_client: "setup.issue.wrong_client",
  wrong_admin: "setup.issue.wrong_admin",
  no_provider: "setup.issue.no_provider",
  unreachable: "setup.issue.unreachable",
  port_in_use: "setup.issue.port_in_use",
  folder_in_use: "setup.issue.folder_in_use",
  user_exists: "setup.issue.user_exists",
  not_allowed: "setup.issue.not_allowed",
};

/** Words the answer of the setup; what has no text of its own comes from a database or provider. */
export function useIssues(): (failure: ApiFailure) => Issues {
  const t = useTexts();
  const word = useFailureText();
  return (failure) => {
    if (failure.code === "forbidden") return { "": t("setup.issue.forbidden") };
    if (failure.code === "outdated") return { "": t("setup.issue.outdated") };
    if (failure.code === "unreachable") return { "": t("setup.issue.closed") };
    if (failure.code === "internal") return { "": t("setup.issue.internal") };
    if (failure.issues.length === 0) return { "": word(failure) };
    return Object.fromEntries(
      failure.issues.map(({ path, message }) => {
        const key = ISSUES[message];
        return [path, key ? t(key) : message];
      }),
    );
  };
}

interface TextFieldProps {
  label: string;
  hint?: ReactNode;
  error?: string;
  value: string;
  onChange: (value: string) => void;
  type?: "text" | "password" | "email" | "number";
  /** Whether it is an address, a path or a code. */
  code?: boolean;
  placeholder?: string;
}

/** A line of text with its label and what is wrong with it. */
export function TextField({ label, hint, error, value, onChange, type = "text", code, placeholder }: TextFieldProps) {
  return (
    <Field label={label} hint={hint} error={error}>
      {(control) => (
        <Input
          {...control}
          type={type}
          code={code}
          value={value}
          placeholder={placeholder}
          // Browsers must not fill in or keep the passwords of others here.
          autoComplete={type === "password" ? "new-password" : "off"}
          spellCheck={false}
          onChange={(event) => onChange(event.target.value)}
        />
      )}
    </Field>
  );
}
