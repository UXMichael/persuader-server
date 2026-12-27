// All calls of the server. In a browser they go there directly, with the cookie of the session. In the desktop
// app they go through its Rust side, which holds the token, to the chosen server.
import { invoke, isTauri } from "@tauri-apps/api/core";

export type Role = "user" | "admin";
export type UserState = "pending" | "active" | "blocked";

export interface User {
  id: string;
  name: string;
  email: string | null;
  role: Role;
  state: UserState;
  created_at: string;
  last_login_at: string;
}

export interface Me extends User {
  session: string;
  identities: { provider: string; login: string }[];
}

export interface Provider {
  id: string;
  label: string;
  /** Whether the server has a client id and secret for it. */
  ready: boolean;
}

export interface ProviderSetup extends Provider {
  url: string;
  callback: string;
}

export interface Info {
  name: string;
  version: string;
  providers: Provider[];
}

export interface Session {
  id: string;
  kind: "web" | "device";
  name: string;
  created_at: string;
  last_used_at: string;
  expires_at: string;
}

export interface Profile {
  id: string;
  user_id: string;
  name: string;
  description: string;
  config: unknown;
  version: number;
  updated_at: string;
}

export interface ProfileDraft {
  name: string;
  description: string;
  config: unknown;
}

export interface Issue {
  path: string;
  message: string;
}

/** The server refused a request; `code` is the name it gives the reason. */
export class ApiFailure extends Error {
  constructor(
    readonly code: string,
    message: string,
    readonly issues: Issue[] = [],
  ) {
    super(message);
  }
}

export const isDesktop = isTauri();

const SERVER = "persuader-server";
/** The server the desktop app shows. */
export const chosenServer = () => localStorage.getItem(SERVER);
export function chooseServer(url: string | null) {
  if (url === null) localStorage.removeItem(SERVER);
  else localStorage.setItem(SERVER, url);
}

interface Answer {
  status: number;
  body: unknown;
}

async function send(method: string, path: string, body?: unknown): Promise<Answer> {
  if (isDesktop) return invoke<Answer>("request", { url: chosenServer(), method, path, body });
  const response = await fetch(path, {
    method,
    headers: { "x-persuader-request": "1", ...(body !== undefined && { "content-type": "application/json" }) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  try {
    return { status: response.status, body: text === "" ? null : JSON.parse(text) };
  } catch {
    // For example the error page of a proxy.
    return { status: response.status, body: null };
  }
}

async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  let answer: Answer;
  try {
    answer = await send(method, path, body);
  } catch (error) {
    throw new ApiFailure("unreachable", String(error));
  }
  if (answer.status >= 200 && answer.status < 300) return answer.body as T;
  const failure = (answer.body ?? {}) as { error?: string; message?: string; issues?: Issue[] };
  throw new ApiFailure(failure.error ?? "internal", failure.message ?? `HTTP ${answer.status}`, failure.issues);
}

const v1 = "/api/v1";
export const getInfo = () => call<Info>("GET", `${v1}/info`);
export const getMe = () => call<Me>("GET", `${v1}/me`);
export const signOut = () => call<null>("DELETE", `${v1}/session`);
export const listSessions = () => call<Session[]>("GET", `${v1}/me/sessions`);
export const endSession = (id: string) => call<null>("DELETE", `${v1}/me/sessions/${id}`);
export const listProviders = () => call<ProviderSetup[]>("GET", `${v1}/providers`);
export const listUsers = () => call<User[]>("GET", `${v1}/users`);
export const updateUser = (id: string, change: { role?: Role; state?: UserState }) =>
  call<User>("PATCH", `${v1}/users/${id}`, change);
export const deleteUser = (id: string) => call<null>("DELETE", `${v1}/users/${id}`);
/** `user` is an id or `me`. */
export const listProfiles = (user: string) => call<Profile[]>("GET", `${v1}/users/${user}/profiles`);
export const createProfile = (user: string, draft: ProfileDraft) =>
  call<Profile>("POST", `${v1}/users/${user}/profiles`, draft);
/** Fails with `outdated` when the profile is not at `version` any more. */
export const updateProfile = (id: string, version: number, draft: ProfileDraft) =>
  call<Profile>("PUT", `${v1}/profiles/${id}`, { ...draft, version });
export const deleteProfile = (id: string) => call<null>("DELETE", `${v1}/profiles/${id}`);
/** A one-time code for a tool on this computer. */
export const grantDevice = (name: string, challenge: string) =>
  call<{ code: string }>("POST", `${v1}/device/grants`, { name, challenge });

/** Goes to the provider and comes back to `returnTo`. Only in a browser. */
export const loginUrl = (provider: string, returnTo: string) =>
  `/auth/login/${provider}?return_to=${encodeURIComponent(returnTo)}`;
/** The page of a provider that connects another account. Only in a browser. */
export const linkUrl = async (provider: string) =>
  (await call<{ url: string }>("POST", `${v1}/me/identities/${provider}`)).url;
export const goTo = (url: string) => window.location.assign(url);

// The desktop app

export const listServers = () => invoke<[url: string, signedIn: boolean][]>("servers");
/** Signs in through the browser and returns the complete address. */
export const connectServer = (url: string) => invoke<string>("connect", { url });
export const cancelConnect = () => invoke<void>("cancel_connect");
export const forgetServer = (url: string) => invoke<void>("forget_server", { url });
export const openInBrowser = (page: string) => invoke<void>("open_page", { url: chosenServer(), page });
