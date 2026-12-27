import { useCallback, useEffect, useRef, useState } from "react";
import { ApiFailure } from "./api";
import { useTexts, type Key } from "./i18n";

export interface Loaded<T> {
  value: T | null;
  error: ApiFailure | null;
  reload: () => void;
}

/** Loads something when the page opens and whenever `load` changes; an outdated answer is dropped. */
export function useLoaded<T>(load: () => Promise<T>): Loaded<T> {
  const [state, setState] = useState<Omit<Loaded<T>, "reload">>({ value: null, error: null });
  const latest = useRef(0);
  const reload = useCallback(() => {
    const own = ++latest.current;
    load().then(
      (value) => own === latest.current && setState({ value, error: null }),
      (error) => own === latest.current && setState((state) => ({ ...state, error: asFailure(error) })),
    );
  }, [load]);
  useEffect(() => {
    setState({ value: null, error: null });
    reload();
    return () => void latest.current++;
  }, [reload]);
  return { ...state, reload };
}

export const asFailure = (error: unknown): ApiFailure =>
  error instanceof ApiFailure ? error : new ApiFailure("internal", String(error));

const FAILURES: Record<string, Key> = {
  sign_in_required: "failure.sign_in_required",
  not_active: "failure.not_active",
  forbidden: "failure.forbidden",
  not_found: "failure.not_found",
  outdated: "failure.outdated",
  name_taken: "failure.name_taken",
  provider_not_ready: "failure.provider_not_ready",
  invalid: "failure.invalid",
  unreachable: "failure.unreachable",
};

/** Words the reason why the server refused a request. */
export function useFailureText(): (failure: ApiFailure) => string {
  const t = useTexts();
  return (failure) => {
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
