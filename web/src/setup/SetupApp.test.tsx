import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { setLanguage } from "../i18n";
import { takeKey } from "./api";
import { SetupApp } from "./SetupApp";

const fake = {
  routes: {} as Record<string, (body: never) => { status?: number; body?: unknown }>,
  calls: [] as [string, unknown][],
  keys: [] as string[],
};
const START = {
  version: "1.2.3",
  folder: "/srv/persuader",
  existing: null,
  suggested: { folder: "/srv/persuader", port: 8420, name: "nas" },
};
const EMPTY = { label: "PostgreSQL", state: "empty", newer: false, installation: null };
const INSTALLED = {
  label: "PostgreSQL",
  state: "installed",
  newer: false,
  installation: {
    users: 3,
    admin: true,
    servers: ["nas"],
    key_known: false,
    shared: {
      public_url: "https://persuader.example.com/",
      providers: [{ id: "entra", url: "https://login.microsoftonline.com/t/v2.0", client_id: "id" }],
    },
  },
};
const user = userEvent.setup();

beforeEach(() => {
  setLanguage("en");
  window.history.replaceState(null, "", "/setup.html#the-key");
  takeKey();
  fake.calls = [];
  fake.keys = [];
  fake.routes = {
    "/api/setup": () => ({ body: START }),
    "/api/setup/database": () => ({ body: EMPTY }),
    "/api/setup/key": () => ({ body: null }),
    "/api/setup/provider": ({ url }: { url: string }) => ({ body: { url } }),
    "/api/setup/keycloak-user": () => ({ body: null }),
    "/api/setup/install": () => ({
      body: { folder: "/srv/persuader", program: "/srv/persuader-server", url: "http://localhost:8420/claim-admin#t", needs_admin: true, former: null },
    }),
  };
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    const sent = init.body ? JSON.parse(init.body as string) : undefined;
    fake.calls.push([path, sent]);
    fake.keys.push((init.headers as Record<string, string>)["x-persuader-setup"]!);
    const answer = fake.routes[path]!(sent as never);
    return new Response(JSON.stringify(answer.body ?? null), { status: answer.status ?? 200 });
  });
});
afterEach(cleanup);

const click = (name: string) => user.click(screen.getByRole("button", { name }));
const enter = async (label: string, text: string) => {
  const field = await screen.findByLabelText(label);
  await user.clear(field);
  await user.type(field, text);
};
const sent = (path: string) => fake.calls.filter(([called]) => called === path).at(-1)?.[1] as Record<string, never>;

async function connect() {
  await enter("User", "anna");
  await click("Check connection");
}

test("a new installation asks for everything and saves it at the end", async () => {
  render(<SetupApp />);
  await connect();
  await screen.findByText(/This will be a new installation/);
  await click("Next");
  await screen.findByLabelText("Address in the browser");
  await click("Next");

  // The mistake is shown at its field.
  fake.routes["/api/setup/provider"] = () => ({
    status: 422,
    body: { error: "invalid", issues: [{ path: "client_secret", message: "wrong_client" }] },
  });
  await enter("Address of the realm", "https://sso.example.com/realms/work");
  await enter("Client ID", "persuader");
  await enter("Client secret", "wrong");
  await click("Next");
  await waitFor(() => expect(screen.getByLabelText("Client secret").getAttribute("aria-invalid")).toBe("true"));
  fake.routes["/api/setup/provider"] = ({ url }: { url: string }) => ({ body: { url } });
  await click("Next");

  await user.click(await screen.findByLabelText("GitHub"));
  expect(screen.getByText("http://localhost:8420/auth/callback/github")).toBeTruthy();
  await user.click(screen.getByLabelText("GitHub"));
  await click("Next");

  await user.click(await screen.findByLabelText("No, it has to be created"));
  await enter("User name", "ada");
  await click("Next");
  await screen.findByText(/New installation/);
  expect(sent("/api/setup/keycloak-user")).toMatchObject({ username: "ada", url: "https://sso.example.com/realms/work" });
  expect(sent("/api/setup/install")).toBeUndefined();

  await click("Install and start");
  const link = await screen.findByRole("link", { name: "Sign in as administrator" });
  expect(link.getAttribute("href")).toBe("http://localhost:8420/claim-admin#t");
  expect(sent("/api/setup/install")).toMatchObject({
    existing: null,
    folder: "/srv/persuader",
    listen: "127.0.0.1:8420",
    providers: [{ id: "keycloak", client_id: "persuader" }],
  });
  expect(new Set(fake.keys)).toEqual(new Set(["the-key"]));
  expect(window.location.hash).toBe("");
});

test("a further server only needs the key", async () => {
  fake.routes["/api/setup/database"] = () => ({ body: INSTALLED });
  render(<SetupApp />);
  await connect();
  await screen.findByText("There is an installation in this database already.");
  fake.routes["/api/setup/key"] = () => ({
    status: 422,
    body: { error: "invalid", issues: [{ path: "key", message: "wrong_key" }] },
  });
  await enter("Key of the installation", "abc");
  await click("Next");
  await screen.findByText("The key does not fit this installation.");
  fake.routes["/api/setup/key"] = () => ({ body: null });
  await click("Next");
  expect(await screen.findByLabelText("Address in the browser")).toHaveProperty("value", "https://persuader.example.com");
  await click("Next");
  await screen.findByText("Taken over from the database");
  await click("Install and start");
  await screen.findByText("Installation finished");
  expect(sent("/api/setup/install")).toMatchObject({ existing: { key: "abc", change: false }, providers: [] });
});

test("a separate instance gets another database", async () => {
  fake.routes["/api/setup/database"] = ({ name }: { name: string }) =>
    name === "persuader" ? { body: INSTALLED } : { body: { ...EMPTY, state: "missing" } };
  render(<SetupApp />);
  await connect();
  await user.click(await screen.findByLabelText(/Yes, a separate instance/));
  await click("Next");
  expect(screen.getByLabelText("Name of the database")).toHaveProperty("value", "persuader_2");
  await click("Check connection");
  await screen.findByText(/The installation will create it/);
});

test("a mistake that the installation finds leads back to its step", async () => {
  fake.routes["/api/setup/database"] = () => ({
    body: { ...INSTALLED, installation: { ...INSTALLED.installation, key_known: true } },
  });
  fake.routes["/api/setup/install"] = () => ({
    status: 422,
    body: { error: "invalid", issues: [{ path: "listen", message: "port_in_use" }] },
  });
  render(<SetupApp />);
  await connect();
  await screen.findByText("There is an installation in this database already.");
  await click("Next");
  await click("Next");
  await click("Install and start");
  expect((await screen.findByLabelText("Address and port to listen on")).getAttribute("aria-invalid")).toBe("true");
});
