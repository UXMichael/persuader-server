// All calls of the server. In a browser they go there directly, with the cookie of the session. In the desktop
// app they go through its Rust side, which holds the token, to the chosen server.
import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import {
  connectBrowser,
  createApi,
  createCall,
  createLive,
  type Answer,
  type Connect,
  type Project,
} from "@uxmichael/persuader-projects";

export { ApiFailure } from "@uxmichael/persuader-projects";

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

/** A part of the knowledge that is searched by itself, as the signed-in user sees it. */
export interface Topic {
  id: string;
  /** How clients address it. */
  key: string;
  name: string;
  description: string;
  language: TopicLanguage;
  /** Whether all users may read it, or only its members. */
  everyone: boolean;
  version: number;
  updated_at: string;
  /** Whether the user may add and delete documents. */
  can_edit: boolean;
  documents: number;
  passages: number;
}

export type TopicLanguage = "german" | "english" | "other";

export interface TopicDraft {
  name: string;
  description: string;
  everyone: boolean;
}

export interface TopicMember {
  user_id: string;
  name: string;
  email: string | null;
  can_edit: boolean;
}

export interface TopicDocument {
  id: string;
  name: string;
  bytes: number;
  passages: number;
  created_at: string;
  /** Whether the search by meaning can find it. */
  embedded: boolean;
  /** The embedding model failed; the server tries again. */
  failed: boolean;
}

export interface FoundPassage {
  topic: string;
  document_id: string;
  document: string;
  title: string;
  /** 0 when the document has no lines. */
  line: number;
  text: string;
  /** At most 1; null when only keywords found it. */
  similarity: number | null;
}

export interface Named {
  id: string;
  name: string;
}

/** A package that the tools can install, as the server read it from its files. */
export interface Extension {
  name: string;
  /** Written by its author, so untrusted. */
  contents: {
    version: string;
    description: string;
    requires: string;
    mcp_servers: object;
    profiles: object;
    hooks: { before_tool: object[]; after_tool: object[] };
    commands: string[];
    skills: string[];
    prompts: string[];
    /** Keys of the manifest that have no effect. */
    unknown: string[];
  };
  bytes: number;
  everyone: boolean;
  /** The ids; empty for those who are no administrators. */
  teams: string[];
  version: number;
  updated_at: string;
}

export interface ExtensionFile {
  /** In the folder of the extension, with `/`. */
  path: string;
  /** Base64. */
  content: string;
}

/** A program that runs workflows for the users of projects. */
export interface Runner extends Named {
  online: boolean;
  blocked: boolean;
  /** "" before it has signed in. */
  version: string;
  created_at: string;
  seen_at: string | null;
  /** The ids of those whose workflows it runs. */
  projects: string[];
}

/** Checks what users save, on the server. */
export interface Plugin {
  name: string;
  /** Written by its author, so untrusted. */
  about: { version: string; summary: string; events: string[] };
  fingerprint: string;
  bytes: number;
  settings: object;
  active: boolean;
  version: number;
  updated_at: string;
}

export interface Server {
  id: string;
  name: string;
  version: string;
  started_at: string;
  seen_at: string;
}

export interface System {
  /** Of the server that answers. */
  version: string;
  database: string;
  /** `newer`: a newer server has changed them already. */
  tables: { current: number; pending: string[]; newer: boolean };
  servers: Server[];
}

export interface Updates {
  available: { version: string; url: string } | null;
}

/** A project as this server sends it. */
export interface ProjectWithTopics extends Project {
  /** The knowledge of the project. */
  topics: { key: string; name: string }[];
}

export const isDesktop = isTauri();

const SERVER = "persuader-server";
/** The server the desktop app shows. */
export const chosenServer = () => localStorage.getItem(SERVER);
export function chooseServer(url: string | null) {
  if (url === null) localStorage.removeItem(SERVER);
  else localStorage.setItem(SERVER, url);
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

const call = createCall(send);
/** Teams, portfolios, programmes, projects and boards. */
export const projectsApi = createApi(call);

const v1 = "/api/v1";

/** In the desktop app its Rust side holds the connection, because of the token. */
const connectDesktop: Connect = (onText, onEnd) => {
  const name = crypto.randomUUID();
  const texts = new Channel<string>(onText);
  invoke("open_live", { url: chosenServer(), name, texts }).then(onEnd, onEnd);
  return {
    send: (text) => void invoke("send_live", { name, text }),
    close: () => void invoke("close_live", { name }),
  };
};
/** Tells at once when a board changes. */
export const live = createLive(isDesktop ? connectDesktop : connectBrowser(`${v1}/live`));

export const getInfo = () => call<Info>("GET", `${v1}/info`);
export const getMe = () => call<Me>("GET", `${v1}/me`);
export const signOut = () => call<null>("DELETE", `${v1}/session`);
/** Makes the signed-in user the first administrator, with the token of `persuader-server setup`. */
export const claimAdmin = (token: string) => call<null>("POST", `${v1}/me/admin`, { token });
export const listSessions = () => call<Session[]>("GET", `${v1}/me/sessions`);
export const endSession = (id: string) => call<null>("DELETE", `${v1}/me/sessions/${id}`);
export const listProviders = () => call<ProviderSetup[]>("GET", `${v1}/providers`);
export const getSystem = () => call<System>("GET", `${v1}/system`);
/** Lets the server ask GitHub. */
export const findUpdates = () => call<Updates>("GET", `${v1}/system/updates`);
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
/** `semantic` says whether the server also searches by meaning. */
export const listTopics = () => call<{ semantic: boolean; topics: Topic[] }>("GET", `${v1}/knowledge`);
const topicPath = (key: string) => `${v1}/knowledge/topics/${encodeURIComponent(key)}`;
export const createTopic = (draft: TopicDraft & { language: TopicLanguage }) =>
  call<Topic>("POST", `${v1}/knowledge/topics`, draft);
/** Fails with `outdated` when the topic is not at `version` any more. */
export const updateTopic = (key: string, version: number, draft: TopicDraft) =>
  call<Topic>("PUT", topicPath(key), { ...draft, version });
export const deleteTopic = (key: string) => call<null>("DELETE", topicPath(key));
export const listTopicMembers = (key: string) => call<TopicMember[]>("GET", `${topicPath(key)}/members`);
export const setTopicMember = (key: string, user: string, canEdit: boolean) =>
  call<null>("PUT", `${topicPath(key)}/members/${user}`, { can_edit: canEdit });
export const deleteTopicMember = (key: string, user: string) => call<null>("DELETE", `${topicPath(key)}/members/${user}`);
export const listDocuments = (key: string) => call<TopicDocument[]>("GET", `${topicPath(key)}/documents`);
/** `content` is Base64. A document with the same name is replaced. */
export const addDocument = (key: string, name: string, content: string) =>
  call<{ id: string }>("POST", `${topicPath(key)}/documents`, { name, content });
export const deleteDocument = (key: string, id: string) => call<null>("DELETE", `${topicPath(key)}/documents/${id}`);
/** Address of the original file. Only in a browser, which sends the cookie. */
export const documentUrl = (key: string, id: string) => `${topicPath(key)}/documents/${id}`;
export const searchKnowledge = (topics: string[], query: string) =>
  call<{ semantic: boolean; passages: FoundPassage[] }>("POST", `${v1}/knowledge/search`, { topics, query });

export const listExtensions = () => call<Extension[]>("GET", `${v1}/extensions`);
/** Nobody but administrators sees it before it is offered. */
export const createExtension = (files: ExtensionFile[]) => call<Extension>("POST", `${v1}/extensions`, { files });
const extensionPath = (name: string) => `${v1}/extensions/${encodeURIComponent(name)}`;
/** These two fail with `outdated` when the extension is not at `version` any more. */
export const replaceExtension = (name: string, version: number, files: ExtensionFile[]) =>
  call<Extension>("PUT", `${extensionPath(name)}/files`, { version, files });
export const offerExtension = (name: string, version: number, everyone: boolean, teams: string[]) =>
  call<Extension>("PUT", extensionPath(name), { version, everyone, teams });
export const deleteExtension = (name: string) => call<null>("DELETE", extensionPath(name));

export const listPlugins = () => call<Plugin[]>("GET", `${v1}/plugins`);
/** `component` is Base64. */
export const createPlugin = (component: string) => call<Plugin>("POST", `${v1}/plugins`, { component });
const pluginPath = (name: string) => `${v1}/plugins/${encodeURIComponent(name)}`;
export const replacePlugin = (name: string, version: number, component: string) =>
  call<Plugin>("PUT", `${pluginPath(name)}/component`, { version, component });
export const updatePlugin = (name: string, version: number, active: boolean, settings: object) =>
  call<Plugin>("PUT", pluginPath(name), { version, active, settings });
export const deletePlugin = (name: string) => call<null>("DELETE", pluginPath(name));

/** For administrators: the runners, and all projects that they can be released for. */
export const listRunners = () => call<{ runners: Runner[]; projects: Named[] }>("GET", `${v1}/runners`);
/** Nobody can see the key again. */
export const createRunner = (name: string, projects: string[]) =>
  call<{ id: string; key: string }>("POST", `${v1}/runners`, { name, projects });
export const updateRunner = ({ id, name, blocked, projects }: Pick<Runner, "id" | "name" | "blocked" | "projects">) =>
  call<null>("PUT", `${v1}/runners/${id}`, { name, blocked, projects });
export const deleteRunner = (id: string) => call<null>("DELETE", `${v1}/runners/${id}`);
/** The old one ends. */
export const newRunnerKey = (id: string) => call<{ key: string }>("POST", `${v1}/runners/${id}/key`);

/** Only what a choice needs; the pages for teams have their own calls. */
export const listTeams = () => call<Named[]>("GET", `${v1}/teams`);

/** Lets everybody who sees a project read a topic. */
export const addProjectTopic = (project: string, key: string) =>
  call<null>("PUT", `${v1}/projects/${project}/topics/${encodeURIComponent(key)}`);
export const removeProjectTopic = (project: string, key: string) =>
  call<null>("DELETE", `${v1}/projects/${project}/topics/${encodeURIComponent(key)}`);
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
/** Lets the user save a file, `content` as Base64. In a browser the pages download it themselves. */
export const saveFile = isDesktop
  ? (name: string, content: string) => invoke<void>("save_file", { name, content })
  : undefined;

/** A link of a document; only `https:` and `http:`. */
export const openLink = (url: string) =>
  isDesktop ? void invoke("open_link", { url }) : void window.open(url, "_blank", "noopener,noreferrer");
export const openInBrowser = (page: string) => invoke<void>("open_page", { url: chosenServer(), page });
