import { useEffect, useState } from "react";
import type { ApiFailure } from "./api";
import { useTexts, type Key } from "./i18n";

export { asFailure, useAction, useLoaded, type Loaded } from "@uxmichael/persuader-projects";

const FAILURES: Record<string, Key> = {
  sign_in_required: "failure.sign_in_required",
  not_active: "failure.not_active",
  forbidden: "failure.forbidden",
  not_found: "failure.not_found",
  outdated: "failure.outdated",
  name_taken: "failure.name_taken",
  provider_not_ready: "failure.provider_not_ready",
  invalid: "failure.invalid",
  plugin_failed: "failure.plugin_failed",
  updates_unreachable: "failure.updates_unreachable",
  unreachable: "failure.unreachable",
};

/** Words the reason why the server refused a request. */
export function useFailureText(): (failure: ApiFailure) => string {
  const t = useTexts();
  return (failure) => {
    // The words of a plugin.
    if (failure.code === "refused") return t("failure.refused", { reason: failure.message });
    const key = FAILURES[failure.code];
    return key ? t(key) : t("failure.internal");
  };
}

const NAVIGATED = "navigated";

/** Changes the address without loading the page again. */
export function navigate(path: string, options: { replace?: boolean } = {}) {
  if (options.replace) window.history.replaceState(null, "", path);
  else window.history.pushState(null, "", path);
  window.dispatchEvent(new Event(NAVIGATED));
}

/** The address of the page, `/users/1?x=y`. */
export function useAddress(): URL {
  const [address, setAddress] = useState(window.location.href);
  useEffect(() => {
    const update = () => setAddress(window.location.href);
    window.addEventListener("popstate", update);
    window.addEventListener(NAVIGATED, update);
    return () => {
      window.removeEventListener("popstate", update);
      window.removeEventListener(NAVIGATED, update);
    };
  }, []);
  return new URL(address);
}
