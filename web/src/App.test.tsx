import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { App } from "./App";
import * as api from "./api";
import { takeClaim } from "./pages/ClaimPage";
import { readRequest } from "./pages/ConnectPage";
import { setLanguage } from "./i18n";
import de from "./locales/de.json";
import en from "./locales/en.json";

type Answer = { status?: number; body?: unknown };
const fake = vi.hoisted(() => ({
  routes: {} as Record<string, (body: unknown) => Answer | Promise<Answer>>,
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
    const answer = (await fake.routes[key]?.(sent)) ?? { status: 404, body: { error: "not_found" } };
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

const PLUGIN = {
  name: "wip-limit",
  about: { version: "1.0.0", summary: "Limits\u202e lanes", events: ["move-item"] },
  fingerprint: "ab12",
  bytes: 80_000,
  settings: {},
  active: false,
  version: 1,
  updated_at: DATE,
};

test("an administrator uploads a plugin, sets it up and turns it on", async () => {
  let plugins: (typeof PLUGIN)[] = [];
  fake.routes["GET /api/v1/plugins"] = () => ({ body: plugins });
  fake.routes["POST /api/v1/plugins"] = () => {
    plugins = [PLUGIN];
    return { status: 201, body: PLUGIN };
  };
  fake.routes["PUT /api/v1/plugins/wip-limit"] = (sent) => {
    plugins = [{ ...plugins[0]!, ...(sent as object), version: plugins[0]!.version + 1 }];
    return { body: plugins[0] };
  };
  window.history.replaceState(null, "", "/plugins");
  render(<App />);
  const input = await screen.findByLabelText<HTMLInputElement>("Upload plugin", { selector: "input" });
  await user.upload(input, new File(["ä"], "wip_limit.wasm"));
  const entry = within(await screen.findByRole("listitem", { name: "wip-limit" }));
  expect(fake.calls).toContainEqual(["POST /api/v1/plugins", { component: "w6Q=" }]);
  expect(entry.getByText("Off")).toBeTruthy();
  expect(entry.getByText("Limits\\u202e lanes")).toBeTruthy();
  expect(entry.getByText("Work items that move to another lane")).toBeTruthy();

  await user.click(entry.getByText("Settings", { selector: "summary, summary *" }));
  const settings = () => entry.getByRole("textbox", { name: "Settings" });
  await user.clear(settings());
  await user.type(settings(), "[[1]");
  await user.click(entry.getByRole("button", { name: "Save" }));
  expect(entry.getByText("This is no JSON object.")).toBeTruthy();
  await user.clear(settings());
  await user.type(settings(), '{{"review": 2}');
  await user.click(entry.getByRole("button", { name: "Save" }));
  const saved = ["PUT /api/v1/plugins/wip-limit", { version: 1, active: false, settings: { review: 2 } }];
  await waitFor(() => expect(fake.calls).toContainEqual(saved));

  await user.click(await screen.findByRole("button", { name: "Turn on wip-limit" }));
  expect(await entry.findByText("On")).toBeTruthy();
  const on = { version: 2, active: true, settings: { review: 2 } };
  expect(fake.calls).toContainEqual(["PUT /api/v1/plugins/wip-limit", on]);
});

test("only the button that was pressed shows that something is under way", async () => {
  const other = { ...PLUGIN, name: "names" };
  fake.routes["GET /api/v1/plugins"] = () => ({ body: [PLUGIN, other] });
  let answer = (_: Answer) => {};
  fake.routes["PUT /api/v1/plugins/names"] = () => new Promise((resolve) => (answer = resolve));
  window.history.replaceState(null, "", "/plugins");
  render(<App />);
  const pressed = await screen.findByRole("button", { name: "Turn on names" });
  await user.click(pressed);
  expect(pressed.textContent).toBe("Saving …");
  expect(pressed.getAttribute("aria-busy")).toBe("true");
  const rest = screen.getByRole("button", { name: "Turn on wip-limit" });
  expect(rest.textContent).toBe("Turn on");
  expect(rest).toHaveProperty("disabled", true);
  await user.click(pressed);
  expect(fake.calls.filter(([key]) => key.startsWith("PUT"))).toHaveLength(1);
  answer({ body: other });
  await waitFor(() => expect(pressed.textContent).toBe("Turn on"));
});

test("a failed check for updates can be tried again", async () => {
  fake.routes["GET /api/v1/system/updates"] = () => ({ status: 502, body: { error: "no_updates" } });
  window.history.replaceState(null, "", "/system");
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "Check for updates" }));
  fake.routes["GET /api/v1/system/updates"] = () => ({ body: { available: null } });
  await user.click(await screen.findByRole("button", { name: "Try again" }));
  expect(await screen.findByText("This server has the newest version.")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Check for updates" })).toBeTruthy();
});

test("the reason of a plugin is shown when it refuses a profile", async () => {
  fake.routes["PUT /api/v1/profiles/p1"] = () => ({
    status: 409,
    body: { error: "refused", message: "Only the mode ask.", plugin: "modes" },
  });
  render(<App />);
  await user.click((await screen.findAllByRole("button", { name: /^Edit/ }))[0]!);
  await user.click(await screen.findByRole("button", { name: "Save" }));
  expect(await screen.findByText("A rule of this server does not allow this: Only the mode ask.")).toBeTruthy();
});

test("an administrator gives a project a topic", async () => {
  topicRoutes();
  const project = { id: "p1", name: "A", description: "", version: 1, updated_at: DATE, teams: [], boards: [] };
  const rights = { manage: true, can_delete: true };
  const place = { parent: null, status: "running", phase: "initiating", priority: null };
  const governance = { roles: [], assign: [], steps: [], documents: [] };
  fake.routes["GET /api/v1/units/p1"] = () => ({ body: { ...project, kind: "project", ...place, ...rights, ...governance } });
  let topics: object[] = [];
  fake.routes["GET /api/v1/projects/p1"] = () => ({ body: { ...project, ...place, ...rights, topics } });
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

test("projects and their boards are pages of the shared package", async () => {
  fake.routes["GET /api/v1/projects"] = () => ({ body: [] });
  fake.routes["GET /api/v1/teams"] = () => ({ body: [] });
  fake.routes["GET /api/v1/directory"] = () => ({ body: { people: [], teams: [{ id: "t1", name: "Web" }], units: [] } });
  fake.routes["POST /api/v1/projects"] = () => ({ status: 201, body: { id: "x1" } });
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "Projects" }));
  await user.click(await screen.findByRole("button", { name: "New project" }));
  await user.type(screen.getByLabelText("Name"), "Shop");
  await user.click(await screen.findByLabelText("Web"));
  await user.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(window.location.pathname).toBe("/projects/x1"));
  expect(fake.calls).toContainEqual([
    "POST /api/v1/projects",
    { name: "Shop", description: "", parent_id: null, teams: ["t1"] },
  ]);

  // The language of the app counts there, too.
  act(() => setLanguage("de"));
  await user.click(screen.getByRole("button", { name: "Projekte" }));
  expect(await screen.findByRole("button", { name: "Neues Projekt" })).toBeTruthy();
});

test("the header shows the logo, signed in or not", async () => {
  const logo = async () => (await screen.findByText("persuader server")).querySelector("img")?.getAttribute("src");
  const { unmount } = render(<App />);
  await screen.findByRole("button", { name: "Sign out" });
  expect(await logo()).toBe("/app-icon.svg");
  unmount();
  signedOut();
  render(<App />);
  await screen.findByRole("button", { name: "Continue with Keycloak" });
  expect(await logo()).toBe("/app-icon.svg");
});

test("the link of the setup makes the signed-in account the administrator, once it agrees", async () => {
  let me = { ...ME, role: "user", state: "pending" };
  fake.routes["GET /api/v1/me"] = () => ({ body: me });
  fake.routes["POST /api/v1/me/admin"] = () => ({ status: 400, body: { error: "bad_request", message: "claim_expired" } });
  window.history.replaceState(null, "", "/claim-admin#token");
  takeClaim();
  expect(window.location.hash).toBe("");
  // The way through the provider ends at the start page.
  window.history.replaceState(null, "", "/");
  render(<App />);
  await screen.findByText(/Ada, ada@example.com/);
  expect(fake.calls.some(([key]) => key.includes("/me/admin"))).toBe(false);
  fake.routes["POST /api/v1/me/admin"] = () => {
    me = { ...ME };
    return { status: 204 };
  };
  await user.click(screen.getByRole("button", { name: "Yes, become administrator" }));
  await screen.findByRole("button", { name: "Users" });
  expect(fake.calls).toContainEqual(["POST /api/v1/me/admin", { token: "token" }]);
  expect(sessionStorage.getItem("admin-claim")).toBeNull();
});

test("an administrator creates a runner, sees its key once and blocks it", async () => {
  const PROJECTS = [{ id: "x1", name: "Portal" }, { id: "x2", name: "Intranet" }];
  const runner = { id: "r1", name: "office", online: false, blocked: false, version: "", created_at: DATE, seen_at: null, projects: ["x1"] };
  let runners: (typeof runner)[] = [];
  fake.routes["GET /api/v1/runners"] = () => ({ body: { runners, projects: PROJECTS } });
  fake.routes["POST /api/v1/runners"] = () => {
    runners = [runner];
    return { status: 201, body: { id: "r1", key: "runner_secret" } };
  };
  fake.routes["PUT /api/v1/runners/r1"] = (sent) => {
    runners = [{ ...runner, ...(sent as object) }];
    return { status: 204 };
  };
  window.history.replaceState(null, "", "/runners");
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "New runner" }));
  await user.type(await screen.findByLabelText("Name"), "office");
  await user.click(screen.getByLabelText("Portal"));
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect((await screen.findByLabelText("runner.env")).textContent).toContain("PERSUADER_RUNNER_KEY=runner_secret");
  expect(fake.calls).toContainEqual(["POST /api/v1/runners", { name: "office", projects: ["x1"] }]);
  const entry = within(await screen.findByRole("listitem", { name: "office" }));
  expect(entry.getByText("Portal · Has never signed in")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "I have saved it" }));
  expect(screen.queryByText(/runner_secret/)).toBeNull();
  await user.click(entry.getByRole("button", { name: "Block: office" }));
  expect(await entry.findByText("Blocked")).toBeTruthy();
  expect(fake.calls).toContainEqual(["PUT /api/v1/runners/r1", { name: "office", blocked: true, projects: ["x1"] }]);
});

test("the questions of workflows are answered in the browser", async () => {
  fake.routes["GET /api/v1/projects"] = () => ({ body: [] });
  fake.routes["GET /api/v1/questions"] = () => ({
    body: [
      {
        id: "q1", run_id: "s1", workflow_id: "w1", workflow: "Plan", project_id: "x1", project: "Portal",
        step: "a", round: 1, asked_at: DATE, kind: "approval", question: { name: "Check", message: "Fine?" },
      },
    ],
  });
  fake.routes["POST /api/v1/questions/q1/answer"] = () => ({ status: 204 });
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "Workflows" }));
  await user.click(await screen.findByRole("button", { name: "Approve" }));
  const answer = ["POST /api/v1/questions/q1/answer", { approved: true, note: "" }];
  await waitFor(() => expect(fake.calls).toContainEqual(answer));
});

test("a form of an agent is filled in in the browser", async () => {
  const form = { title: "How?", parts: [{ component: "TextField", id: "days", label: "Days", variant: "number", required: true }] };
  fake.routes["GET /api/v1/projects"] = () => ({ body: [] });
  fake.routes["GET /api/v1/questions"] = () => ({
    body: [
      {
        id: "q2", run_id: "s1", workflow_id: "w1", workflow: "Plan", project_id: "x1", project: "Portal",
        step: "a", round: 1, asked_at: DATE, kind: "form", question: { form, agent: null },
      },
    ],
  });
  fake.routes["POST /api/v1/questions/q2/answer"] = () => ({ status: 204 });
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "Workflows" }));
  await user.type(await screen.findByLabelText("Days"), "3");
  const send = screen.getByRole("button", { name: "Send answer" });
  // It takes a moment, so that nobody clicks without having read it.
  await waitFor(() => expect(send).toHaveProperty("disabled", false));
  await user.click(send);
  await waitFor(() => expect(fake.calls).toContainEqual(["POST /api/v1/questions/q2/answer", { values: { days: 3 } }]));
});

test("a schedule is paused in the browser", async () => {
  const schedule = {
    id: "h1", workflow_id: "w1", user_id: "1", user: "Ada", task: "", days: [1], time: "07:30", time_zone: "Europe/Berlin",
    next_at: DATE, last_at: null, problem: "", workflow_version: 1, outdated: false,
  };
  const workflow = { id: "w1", name: "Weekly report", description: "", version: 1, definition: { format: 1, steps: [], lines: [] } };
  const project = { id: "x1", name: "Portal" };
  fake.routes["GET /api/v1/projects"] = () => ({ body: [project] });
  fake.routes["GET /api/v1/questions"] = () => ({ body: [] });
  fake.routes["GET /api/v1/projects/x1/workflows"] = () => ({
    body: { project, work: true, agents: [], workflows: [workflow], runs: [], runners: [], schedules: [schedule] },
  });
  fake.routes["POST /api/v1/schedules/h1/pause"] = () => ({ status: 204 });
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "Workflows" }));
  const list = within(await screen.findByRole("list", { name: "Schedules" }));
  await user.click(list.getByRole("button", { name: /Pause/ }));
  await waitFor(() => expect(fake.calls).toContainEqual(["POST /api/v1/schedules/h1/pause", undefined]));
});
