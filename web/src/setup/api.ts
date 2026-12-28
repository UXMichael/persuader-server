// The requests of the setup, see `src/setup/mod.rs`.
import { createCall } from "@uxmichael/persuader-projects";

export type DatabaseKind = "postgres" | "mariadb" | "mssql" | "oracle";

export interface Database {
  kind: DatabaseKind;
  host: string;
  port: number;
  name: string;
  user: string;
  /** Empty for the one that the server has already. */
  password: string;
  secure: boolean;
}

export interface Start {
  version: string;
  folder: string;
  existing: { database: Database | null; listen: string | null; name: string | null } | null;
  suggested: { folder: string; port: number; name: string };
}

export interface Shared {
  public_url: string;
  providers: { id: ProviderId; url: string; client_id: string }[];
}

export interface Found {
  label: string;
  state: "missing" | "empty" | "installed";
  newer: boolean;
  installation: {
    users: number;
    admin: boolean;
    servers: string[];
    shared: Shared | null;
    key_known: boolean;
  } | null;
}

export type ProviderId = "keycloak" | "entra" | "github" | "gitlab" | "google";

export interface Provider {
  id: ProviderId;
  url: string;
  client_id: string;
  client_secret: string;
}

export interface KeycloakUser {
  url: string;
  admin: string;
  admin_password: string;
  username: string;
  email: string;
  first_name: string;
  last_name: string;
  password: string;
}

export interface Installation {
  database: Database;
  existing: { key: string; change: boolean } | null;
  folder: string;
  replace: boolean;
  listen: string;
  public_url: string;
  name: string;
  providers: Provider[];
}

export interface Installed {
  folder: string;
  /** The path of persuader-server. */
  program: string;
  url: string;
  needs_admin: boolean;
  former: string | null;
}

const KEY = "setup-key";

/** Moves the key from the address to this tab, so that it stays out of the history. */
export function takeKey() {
  const key = window.location.hash.slice(1);
  if (!key) return;
  sessionStorage.setItem(KEY, key);
  window.history.replaceState(null, "", window.location.pathname);
}

const call = createCall(async (method, path, body) => {
  const answer = await fetch(path, {
    method,
    headers: { "content-type": "application/json", "x-persuader-setup": sessionStorage.getItem(KEY) ?? "" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await answer.text();
  return { status: answer.status, body: text ? JSON.parse(text) : null };
});

export const getStart = () => call<Start>("GET", "/api/setup");
export const lookAtDatabase = (database: Database) => call<Found>("POST", "/api/setup/database", database);
export const checkKey = (database: Database, key: string) => call<null>("POST", "/api/setup/key", { database, key });
/** Returns the address that has to be saved. */
export const checkProvider = (provider: Provider, publicUrl: string) =>
  call<{ url: string }>("POST", "/api/setup/provider", { ...provider, public_url: publicUrl });
export const createKeycloakUser = (user: KeycloakUser) => call<null>("POST", "/api/setup/keycloak-user", user);
export const install = (installation: Installation) => call<Installed>("POST", "/api/setup/install", installation);
