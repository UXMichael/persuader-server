import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { App } from "./App";
import * as api from "./api";
import { moved } from "./pages/BoardPage";
import { readRequest } from "./pages/ConnectPage";
import { setLanguage } from "./i18n";
import de from "./locales/de.json";
import en from "./locales/en.json";

const fake = vi.hoisted(() => ({
  routes: {} as Record<string, (body: unknown) => { status?: number; body?: unknown }>,
  calls: [] as [string, unknown][],
}));

const INFO = {
  name: "persuader-server",
  version: "1.2.3",
  providers: [
    { id: "github", label: "GitHub", ready: false },
    { id: "keycloak", label: "Keycloak", ready: true },
  ],
};
const DATE = "2026-12-27T10:00:00Z";
const ME = {
  id: "1",
  name: "Ada",
  email: "ada@example.com",
  role: "admin",
  state: "active",
  created_at: DATE,
  last_login_at: DATE,
  session: "s1",
  identities: [{ provider: "keycloak", login: "ada" }],
};
const PROFILE = { id: "p1", user_id: "1", name: "Work", description: "", config: { model: "opus" }, version: 3, updated_at: DATE };

const user = userEvent.setup();

beforeEach(() => {
  setLanguage("en");
  window.history.replaceState(null, "", "/");
  fake.calls = [];
  fake.routes = {
    "GET /api/v1/info": () => ({ body: INFO }),
    "GET /api/v1/me": () => ({ body: ME }),
    "GET /api/v1/users/me/profiles": () => ({ body: [PROFILE] }),
  };
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    const key = `${init.method} ${path}`;
    const sent = init.body ? JSON.parse(init.body as string) : undefined;
    fake.calls.push([key, sent]);
    const answer = fake.routes[key]?.(sent) ?? { status: 404, body: { error: "not_found" } };
    const text = answer.body === undefined ? null : JSON.stringify(answer.body);
    return new Response(text, { status: answer.status ?? 200 });
  });
});
afterEach(cleanup);

const signedOut = () => {
  fake.routes["GET /api/v1/me"] = () => ({ status: 401, body: { error: "sign_in_required" } });
};

test("all texts are in both languages", () => {
  const keys = (value: object, path = ""): string[] =>
    Object.entries(value).flatMap(([key, inner]) =>
      typeof inner === "string" ? [path + key] : keys(inner as object, `${path}${key}.`),
    );
  expect(keys(de)).toEqual(keys(en));
});

test("only providers that are set up can be used", async () => {
  signedOut();
  render(<App />);
  expect(await screen.findByRole("button", { name: "Continue with Keycloak" })).toHaveProperty("disabled", false);
  expect(screen.getByRole("button", { name: "Continue with GitHub" })).toHaveProperty("disabled", true);
  expect(screen.getByText(/Not set up yet: GitHub/)).toBeTruthy();
});

test("a failed sign-in says why", async () => {
  signedOut();
  window.history.replaceState(null, "", "/?login_error=login_expired");
  render(<App />);
  expect((await screen.findByRole("alert")).textContent).toContain("took too long");
});

test("a new user waits and sees no pages", async () => {
  fake.routes["GET /api/v1/me"] = () => ({ body: { ...ME, role: "user", state: "pending" } });
  render(<App />);
  expect(await screen.findByText("An administrator has to activate your account.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Profiles" })).toBeNull();
});

test("administration is for administrators only", async () => {
  fake.routes["GET /api/v1/me"] = () => ({ body: { ...ME, role: "user" } });
  window.history.replaceState(null, "", "/users");
  render(<App />);
  expect(await screen.findByRole("heading", { name: "My profiles" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Users" })).toBeNull();
});

test("a profile is saved over the version it was opened with, and mistakes are shown at the field", async () => {
  fake.routes["PUT /api/v1/profiles/p1"] = () => ({
    status: 422,
    body: { error: "invalid", issues: [{ path: "/model", message: "is wrong" }] },
  });
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "Edit: Work" }));
  const config = screen.getByLabelText("Settings (JSON)");
  await user.clear(config);
  await user.type(config, "no json");
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(screen.getByText(/This is no valid JSON/)).toBeTruthy();
  expect(fake.calls.some(([key]) => key.startsWith("PUT"))).toBe(false);

  await user.clear(config);
  await user.type(config, '{{"model": 1}');
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("is wrong")).toBeTruthy();
  expect(config.getAttribute("aria-invalid")).toBe("true");
  expect(fake.calls.at(-1)).toEqual([
    "PUT /api/v1/profiles/p1",
    { name: "Work", description: "", config: { model: 1 }, version: 3 },
  ]);

  fake.routes["PUT /api/v1/profiles/p1"] = () => ({ body: PROFILE });
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByRole("heading", { name: "My profiles" })).toBeTruthy();
});

test("a new profile starts empty and is saved under its name", async () => {
  fake.routes["POST /api/v1/users/me/profiles"] = () => ({ status: 201, body: PROFILE });
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "New profile" }));
  await user.type(screen.getByLabelText("Name"), "Planning");
  await user.click(screen.getByRole("button", { name: "Save" }));
  await screen.findByRole("heading", { name: "My profiles" });
  const [, sent] = fake.calls.find(([key]) => key.startsWith("POST"))!;
  expect(sent).toEqual({ name: "Planning", description: "", config: {} });
});

test("an administrator activates a user and cannot change the own account", async () => {
  const eve = { ...ME, id: "2", name: "Eve", email: null, role: "user", state: "pending" };
  fake.routes["GET /api/v1/users"] = () => ({ body: [eve, ME] });
  fake.routes["PATCH /api/v1/users/2"] = () => ({ body: eve });
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "Users" }));
  await user.click(await screen.findByRole("button", { name: "Activate: Eve" }));
  await waitFor(() => expect(fake.calls).toContainEqual(["PATCH /api/v1/users/2", { state: "active" }]));
  const own = screen.getByText("ada@example.com").closest("tr")!;
  expect(within(own).queryByRole("button")).toBeNull();
});

const TOPIC = {
  id: "t1",
  key: "tax-rules",
  name: "Tax rules",
  description: "",
  language: "english",
  everyone: false,
  version: 2,
  updated_at: DATE,
  can_edit: true,
  documents: 1,
  passages: 3,
};
const DOCUMENT = { id: "d1", name: "vat.md", bytes: 1200, passages: 3, created_at: DATE, embedded: true, failed: false };
const topicRoutes = (topic = TOPIC) => {
  fake.routes["GET /api/v1/knowledge"] = () => ({ body: { semantic: true, topics: [topic] } });
  fake.routes[`GET /api/v1/knowledge/topics/${topic.key}/documents`] = () => ({ body: [DOCUMENT] });
  fake.routes[`GET /api/v1/knowledge/topics/${topic.key}/members`] = () => ({ body: [] });
  fake.routes["GET /api/v1/users"] = () => ({ body: [ME] });
};

test("a new topic opens, takes documents and is searched by itself", async () => {
  topicRoutes();
  fake.routes["POST /api/v1/knowledge/topics"] = () => ({ status: 201, body: TOPIC });
  let uploads = 0;
  fake.routes["POST /api/v1/knowledge/topics/tax-rules/documents"] = () =>
    uploads++ === 0
      ? { status: 422, body: { error: "invalid", issues: [{ path: "content", message: "no text" }] } }
      : { status: 201 };
  const passage = { topic: "tax-rules", document_id: "d1", document: "vat.md", title: "VAT", line: 4, text: "19 %" };
  fake.routes["POST /api/v1/knowledge/search"] = () => ({
    body: { semantic: true, passages: [{ ...passage, similarity: 0.614 }] },
  });
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "Knowledge" }));
  await user.click(await screen.findByRole("button", { name: "New topic" }));
  await user.type(screen.getByLabelText("Name"), "Tax rules");
  await user.click(screen.getByRole("button", { name: "Create topic" }));
  expect(await screen.findByRole("heading", { name: "Tax rules" })).toBeTruthy();
  expect(window.location.pathname).toBe("/knowledge/tax-rules");
  const [, created] = fake.calls.find(([key]) => key === "POST /api/v1/knowledge/topics")!;
  expect(created).toEqual({ name: "Tax rules", description: "", everyone: false, language: "english" });

  // The second file is added although the first one is refused.
  const input = screen.getByLabelText<HTMLInputElement>("Add documents", { selector: "input" });
  await user.upload(input, [new File([""], "empty.md"), new File(["ä"], "ok.md")]);
  expect(await screen.findByText("empty.md: no text")).toBeTruthy();
  await waitFor(() => expect(fake.calls.filter(([key]) => key.endsWith("/documents")).length).toBeGreaterThan(3));
  expect(fake.calls).toContainEqual([
    "POST /api/v1/knowledge/topics/tax-rules/documents",
    { name: "ok.md", content: "w6Q=" },
  ]);

  await user.click(screen.getByRole("tab", { name: "Try the search" }));
  await user.type(screen.getByRole("searchbox"), "vat rate");
  await user.click(screen.getByRole("button", { name: "Search" }));
  expect(await screen.findByText("vat.md, Line 4")).toBeTruthy();
  expect(screen.getByText("Similarity 61 %")).toBeTruthy();
  expect(fake.calls.at(-1)![1]).toEqual({ topics: ["tax-rules"], query: "vat rate" });
});

const EXTENSION = {
  name: "kit",
  contents: {
    version: "1.0.0",
    description: "Tools",
    requires: "",
    mcp_servers: { db: { command: "node", args: ["\u202eserver.js"] } },
    profiles: {},
    hooks: { before_tool: [], after_tool: [] },
    commands: ["go"],
    skills: [],
    prompts: [],
    unknown: [],
  },
  bytes: 1200,
  everyone: false,
  teams: [] as string[],
  version: 1,
  updated_at: DATE,
};

test("an administrator uploads an extension and offers it to a team", async () => {
  let extensions: (typeof EXTENSION)[] = [];
  fake.routes["GET /api/v1/extensions"] = () => ({ body: extensions });
  const team = { id: "t1", name: "Developers", description: "", version: 1, members: [], manage: true };
  fake.routes["GET /api/v1/teams"] = () => ({ body: [team] });
  let uploads = 0;
  fake.routes["POST /api/v1/extensions"] = () => {
    if (uploads++ === 0) return { status: 422, body: { error: "invalid", issues: [{ path: "files", message: "no manifest" }] } };
    extensions = [EXTENSION];
    return { status: 201, body: EXTENSION };
  };
  fake.routes["PUT /api/v1/extensions/kit"] = () => {
    extensions = [{ ...EXTENSION, teams: ["t1"], version: 2 }];
    return { body: extensions[0] };
  };
  window.history.replaceState(null, "", "/extensions");
  render(<App />);
  const input = await screen.findByLabelText<HTMLInputElement>("Upload extension", { selector: "input" });
  const file = (path: string) =>
    Object.defineProperty(new File(["ä"], path.split("/").at(-1)!), "webkitRelativePath", { value: path });
  const folder = [file("kit/extension.json"), file("kit/commands/go.md"), file("kit/.git/config")];
  await user.upload(input, folder);
  expect(await screen.findByText("no manifest")).toBeTruthy();
  await user.upload(input, folder);
  const entry = within(await screen.findByRole("listitem", { name: "kit" }));
  const [, sent] = fake.calls.find(([key]) => key === "POST /api/v1/extensions")!;
  expect(sent).toEqual({
    files: [
      { path: "extension.json", content: "w6Q=" },
      { path: "commands/go.md", content: "w6Q=" },
    ],
  });
  expect(screen.queryByText("no manifest")).toBeNull();
  expect(entry.getByText("Only administrators")).toBeTruthy();
  expect(entry.getByText(/"command": "node"/).textContent).toContain("\\u202eserver.js");

  await user.click(entry.getByText("Who gets it", { selector: "summary, summary *" }));
  await user.click(entry.getByRole("checkbox", { name: "Developers" }));
  await user.click(entry.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("1 team")).toBeTruthy();
  expect(fake.calls).toContainEqual(["PUT /api/v1/extensions/kit", { version: 1, everyone: false, teams: ["t1"] }]);
});

test("a user sees offered extensions and can change nothing", async () => {
  fake.routes["GET /api/v1/me"] = () => ({ body: { ...ME, role: "user" } });
  fake.routes["GET /api/v1/extensions"] = () => ({ body: [EXTENSION] });
  window.history.replaceState(null, "", "/extensions");
  render(<App />);
  expect(await screen.findByText("/go")).toBeTruthy();
  expect(screen.queryByText("Who gets it")).toBeNull();
  expect(screen.queryByRole("button", { name: /Upload|New version|Delete/ })).toBeNull();
});

test("an administrator gives a project a topic", async () => {
  topicRoutes();
  const project = { id: "p1", name: "A", description: "", version: 1, updated_at: DATE, teams: [], boards: [] };
  const rights = { manage: true, can_delete: true };
  let topics: object[] = [];
  fake.routes["GET /api/v1/projects/p1"] = () => ({ body: { ...project, ...rights, topics } });
  fake.routes["PUT /api/v1/projects/p1/topics/tax-rules"] = () => {
    topics = [{ key: "tax-rules", name: "Tax rules" }];
    return { status: 204 };
  };
  window.history.replaceState(null, "", "/projects/p1");
  render(<App />);
  await user.click(await screen.findByRole("combobox", { name: "Add topic" }));
  await user.click(await screen.findByRole("option", { name: /Tax rules/ }));
  await user.click(await screen.findByRole("button", { name: "Open: Tax rules" }));
  expect(window.location.pathname).toBe("/knowledge/tax-rules");
});

test("who may only read a topic can change nothing", async () => {
  topicRoutes({ ...TOPIC, can_edit: false });
  fake.routes["GET /api/v1/me"] = () => ({ body: { ...ME, role: "user" } });
  window.history.replaceState(null, "", "/knowledge/tax-rules");
  render(<App />);
  expect(await screen.findByText("vat.md")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /Add documents|Delete/ })).toBeNull();
  expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual(["Documents 1", "Try the search"]);
});

test("a tool gets its code only after a yes, and on this computer", async () => {
  const visit = vi.spyOn(api, "goTo").mockImplementation(() => {});
  const challenge = "c".repeat(43);
  fake.routes["POST /api/v1/device/grants"] = () => ({ body: { code: "abc" } });
  window.history.replaceState(null, "", `/connect?name=persuader&port=5000&state=x%26y&challenge=${challenge}`);
  render(<App />);
  const allow = await screen.findByRole("button", { name: "Allow" });
  expect(fake.calls.some(([key]) => key.startsWith("POST"))).toBe(false);
  await waitFor(() => expect(allow).toHaveProperty("disabled", false));
  await user.click(allow);
  await waitFor(() => expect(visit).toHaveBeenCalledWith("http://127.0.0.1:5000/callback?code=abc&state=x%26y"));
});

test("an address of a tool is checked", () => {
  const read = (port: string) =>
    readRequest(new URLSearchParams({ name: "x", state: "s", challenge: "c".repeat(43), port }));
  expect(read("5000")?.port).toBe("5000");
  for (const port of ["", "80", "99999", "5000@evil.example", "5000/x"]) expect(read(port), port).toBeNull();
});

test("the system page shows servers that need the update, and asks for updates only on request", async () => {
  const server = { started_at: DATE, seen_at: DATE };
  fake.routes["GET /api/v1/system"] = () => ({
    body: {
      version: "0.10.0",
      database: "PostgreSQL",
      tables: { current: 4, pending: [], newer: false },
      servers: [
        { ...server, id: "a", name: "one", version: "0.10.0" },
        { ...server, id: "b", name: "two", version: "0.9.0" },
      ],
    },
  });
  fake.routes["GET /api/v1/system/updates"] = () => ({ status: 502, body: { error: "updates_unreachable" } });
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "System" }));
  expect(await screen.findByText(/bring all of them to version 0\.10\.0/)).toBeTruthy();
  expect(within(screen.getByRole("row", { name: /two/ })).getByText("Needs the update")).toBeTruthy();
  expect(within(screen.getByRole("row", { name: /one/ })).queryByText("Needs the update")).toBeNull();
  expect(fake.calls.some(([key]) => key.endsWith("/updates"))).toBe(false);

  const check = screen.getByRole("button", { name: "Check for updates" });
  await user.click(check);
  expect((await screen.findByRole("alert")).textContent).toContain("cannot be reached");

  fake.routes["GET /api/v1/system/updates"] = () => ({
    body: { available: { version: "0.11.0", url: "https://example.com/0.11.0" } },
  });
  await user.click(check);
  expect(await screen.findByText("Version 0.11.0 is available.")).toBeTruthy();
  expect(screen.getByText("persuader-server update")).toBeTruthy();
});

const MEMBERS = [
  { id: "1", name: "Ada", role: "lead", active: true },
  { id: "2", name: "Bob", role: "member", active: true },
];
const ITEM = {
  number: 1,
  kind: "task",
  title: "Export orders",
  description: "",
  lane: "backlog",
  assignee_id: null,
  assignee: null,
  author: "Ada",
  comments: 0,
  version: 1,
  created_at: DATE,
  updated_at: DATE,
};
const BOARD = {
  id: "b1",
  project_id: "x1",
  project: { id: "x1", name: "Shop" },
  name: "Sprint",
  team_id: "t1",
  version: 1,
  teams: [{ id: "t1", name: "Web", members: MEMBERS }],
  items: [ITEM, { ...ITEM, number: 2, title: "Import orders", assignee_id: "1", assignee: "Ada" }],
  manage: false,
};

test("a lead adds a member and is asked before giving up the lead", async () => {
  fake.routes["GET /api/v1/me"] = () => ({ body: { ...ME, role: "user" } });
  const team = { id: "t1", name: "Web", description: "", version: 1, members: MEMBERS, manage: true };
  fake.routes["GET /api/v1/teams"] = () => ({ body: [team] });
  fake.routes["GET /api/v1/directory"] = () => ({
    body: {
      people: [...MEMBERS, { id: "3", name: "Eve" }].map(({ id, name }) => ({ id, name, email: null })),
      teams: [{ id: "t1", name: "Web" }],
    },
  });
  fake.routes["PUT /api/v1/teams/t1/members/3"] = () => ({ status: 204 });
  window.history.replaceState(null, "", "/teams");
  render(<App />);
  await user.click(await screen.findByLabelText("Add a member"));
  expect(screen.queryByRole("option", { name: /Bob/ })).toBeNull();
  await user.click(screen.getByRole("option", { name: /Eve/ }));
  await waitFor(() => expect(fake.calls).toContainEqual(["PUT /api/v1/teams/t1/members/3", { role: "member" }]));

  await user.selectOptions(screen.getByLabelText("Role of Ada"), "member");
  expect(screen.getByText("Give up your own lead of “Web”?")).toBeTruthy();
  expect(fake.calls.some(([key]) => key.endsWith("/members/1"))).toBe(false);
  expect(screen.queryByRole("button", { name: "New team" })).toBeNull();
});

test("a new project belongs to the chosen teams", async () => {
  fake.routes["GET /api/v1/projects"] = () => ({ body: [] });
  fake.routes["GET /api/v1/teams"] = () => ({ body: [] });
  fake.routes["GET /api/v1/directory"] = () => ({ body: { people: [], teams: [{ id: "t1", name: "Web" }] } });
  fake.routes["POST /api/v1/projects"] = () => ({ status: 201, body: { id: "x1" } });
  window.history.replaceState(null, "", "/projects");
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "New project" }));
  await user.type(screen.getByLabelText("Name"), "Shop");
  await user.click(await screen.findByLabelText("Web"));
  await user.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(window.location.pathname).toBe("/projects/x1"));
  expect(fake.calls).toContainEqual(["POST /api/v1/projects", { name: "Shop", description: "", teams: ["t1"] }]);
});

test("a work item is moved, and unsaved text is not lost", async () => {
  fake.routes["GET /api/v1/boards/b1"] = () => ({ body: BOARD });
  fake.routes["GET /api/v1/boards/b1/items/1/comments"] = () => ({ body: [] });
  fake.routes["POST /api/v1/boards/b1/items/1/move"] = () => ({ status: 204 });
  fake.routes["PUT /api/v1/boards/b1/items/1"] = () => ({ status: 409, body: { error: "outdated" } });
  window.history.replaceState(null, "", "/boards/b1");
  render(<App />);
  const card = await screen.findByRole("button", { name: "Export orders" });
  expect(screen.queryByRole("button", { name: "Board settings" })).toBeNull();
  await user.click(card);
  await user.selectOptions(screen.getByLabelText("Lane"), "ready");
  const move = ["POST /api/v1/boards/b1/items/1/move", { lane: "ready", before: null }];
  await waitFor(() => expect(fake.calls).toContainEqual(move));

  await user.type(screen.getByLabelText("Title"), "!");
  await user.selectOptions(screen.getByLabelText("Assigned to"), "2");
  await user.click(screen.getByRole("button", { name: "Import orders" }));
  await user.click(screen.getByRole("button", { name: "Keep editing" }));
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText(/Somebody else changed the entry/)).toBeTruthy();
  expect(screen.getByLabelText("Title")).toHaveProperty("value", "Export orders!");
  expect(fake.calls).toContainEqual([
    "PUT /api/v1/boards/b1/items/1",
    { kind: "task", title: "Export orders!", description: "", assignee_id: "2", version: 1 },
  ]);

  await user.click(screen.getByRole("button", { name: "Close" }));
  await user.click(screen.getByRole("button", { name: "Discard" }));
  await user.click(screen.getByLabelText("Only my items"));
  expect(screen.queryByRole("button", { name: "Export orders" })).toBeNull();
  expect(screen.getByRole("button", { name: "Import orders" })).toBeTruthy();
});

test("a moved item goes where the server puts it", () => {
  const items = [1, 2, 3].map((number) => ({ ...ITEM, number }) as api.WorkItem);
  const numbers = (next: api.WorkItem[]) => next.map(({ number, lane }) => `${number} ${lane}`);
  expect(numbers(moved(items, 3, "backlog", 1))).toEqual(["3 backlog", "1 backlog", "2 backlog"]);
  // 1 is in another lane, so it is no place.
  expect(numbers(moved(items, 2, "ready", 1))).toEqual(["1 backlog", "3 backlog", "2 ready"]);
});
