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

export type TeamRole = "member" | "lead";

export interface Member {
  /** The id of the user. */
  id: string;
  name: string;
  role: TeamRole;
  /** Whether the account can be used. */
  active: boolean;
}

export interface Named {
  id: string;
  name: string;
}

export interface Team extends Named {
  description: string;
  version: number;
  members: Member[];
  /** Whether the user may change it. */
  manage: boolean;
}

export interface TeamDraft {
  name: string;
  description: string;
}

/** Whom leads can choose for a team, and which teams for a project. */
export interface Directory {
  people: (Named & { email: string | null })[];
  teams: Named[];
}

export interface ProjectTeam extends Named {
  members: Member[];
}

export interface Board extends Named {
  project_id: string;
  team_id: string | null;
  version: number;
}

export interface Project extends Named {
  description: string;
  version: number;
  updated_at: string;
  teams: ProjectTeam[];
  boards: (Board & { open: number; done: number })[];
  /** The knowledge of the project. */
  topics: { key: string; name: string }[];
  manage: boolean;
  can_delete: boolean;
}

export interface ProjectDraft extends TeamDraft {
  /** The ids. */
  teams: string[];
}

export interface BoardDraft {
  name: string;
  team_id: string | null;
}

/** As on the boards of persuader. */
export const LANES = ["backlog", "ready", "in_progress", "review", "done"] as const;
export type Lane = (typeof LANES)[number];
export const KINDS = ["user_story", "task", "bug", "epic"] as const;
export type Kind = (typeof KINDS)[number];

export interface ItemDraft {
  kind: Kind;
  title: string;
  description: string;
  assignee_id: string | null;
}

export interface WorkItem extends ItemDraft {
  number: number;
  lane: Lane;
  assignee: string | null;
  /** null when the account was deleted. */
  author: string | null;
  comments: number;
  version: number;
  created_at: string;
  updated_at: string;
}

export interface OpenBoard extends Board {
  project: Named;
  teams: ProjectTeam[];
  /** In their order, all lanes together. */
  items: WorkItem[];
  manage: boolean;
}

export interface ItemComment {
  id: string;
  author_id: string | null;
  author: string | null;
  text: string;
  created_at: string;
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
  call<null>("POST", `${topicPath(key)}/documents`, { name, content });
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

export const getDirectory = () => call<Directory>("GET", `${v1}/directory`);
export const listTeams = () => call<Team[]>("GET", `${v1}/teams`);
export const createTeam = (draft: TeamDraft) => call<{ id: string }>("POST", `${v1}/teams`, draft);
export const updateTeam = (id: string, version: number, draft: TeamDraft) =>
  call<null>("PUT", `${v1}/teams/${id}`, { ...draft, version });
export const deleteTeam = (id: string) => call<null>("DELETE", `${v1}/teams/${id}`);
/** Adds a member or changes the role. */
export const setMember = (team: string, user: string, role: TeamRole) =>
  call<null>("PUT", `${v1}/teams/${team}/members/${user}`, { role });
export const removeMember = (team: string, user: string) => call<null>("DELETE", `${v1}/teams/${team}/members/${user}`);

export const listProjects = () => call<Project[]>("GET", `${v1}/projects`);
export const getProject = (id: string) => call<Project>("GET", `${v1}/projects/${id}`);
export const createProject = (draft: ProjectDraft) => call<{ id: string }>("POST", `${v1}/projects`, draft);
export const updateProject = (id: string, version: number, draft: ProjectDraft) =>
  call<null>("PUT", `${v1}/projects/${id}`, { ...draft, version });
export const deleteProject = (id: string) => call<null>("DELETE", `${v1}/projects/${id}`);

export const getBoard = (id: string) => call<OpenBoard>("GET", `${v1}/boards/${id}`);
export const createBoard = (project: string, draft: BoardDraft) =>
  call<{ id: string }>("POST", `${v1}/projects/${project}/boards`, draft);
export const updateBoard = (id: string, version: number, draft: BoardDraft) =>
  call<null>("PUT", `${v1}/boards/${id}`, { ...draft, version });
export const deleteBoard = (id: string) => call<null>("DELETE", `${v1}/boards/${id}`);

const item = (board: string, number: number) => `${v1}/boards/${board}/items/${number}`;
export const createItem = (board: string, lane: Lane, draft: ItemDraft) =>
  call<{ number: number }>("POST", `${v1}/boards/${board}/items`, { ...draft, lane });
export const updateItem = (board: string, number: number, version: number, draft: ItemDraft) =>
  call<null>("PUT", item(board, number), { ...draft, version });
/** In front of the item `before`, or to the end of the lane. */
export const moveItem = (board: string, number: number, lane: Lane, before: number | null) =>
  call<null>("POST", `${item(board, number)}/move`, { lane, before });
export const deleteItem = (board: string, number: number) => call<null>("DELETE", item(board, number));
export const listComments = (board: string, number: number) =>
  call<ItemComment[]>("GET", `${item(board, number)}/comments`);
export const addComment = (board: string, number: number, text: string) =>
  call<null>("POST", `${item(board, number)}/comments`, { text });

/** Lets the teams of a project read a topic. */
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
export const openInBrowser = (page: string) => invoke<void>("open_page", { url: chosenServer(), page });
