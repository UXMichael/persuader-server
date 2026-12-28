import type { Database, DatabaseKind, Found, KeycloakUser, Provider, ProviderId, Start } from "./api";

export const PORTS: Record<DatabaseKind, number> = { postgres: 5432, mariadb: 3306, mssql: 1433, oracle: 1521 };
export const DATABASES: Record<DatabaseKind, string> = {
  postgres: "PostgreSQL",
  mariadb: "MariaDB",
  mssql: "Microsoft SQL Server",
  oracle: "Oracle",
};

export const LABELS: Record<ProviderId, string> = {
  keycloak: "Keycloak",
  entra: "Microsoft Entra ID",
  github: "GitHub",
  gitlab: "GitLab",
  google: "Google",
};
/** One of these is the main one. */
export const MAIN = ["keycloak", "entra"] as const;
export const MORE = ["github", "gitlab", "google"] as const;
const URLS: Record<ProviderId, string> = {
  keycloak: "",
  entra: "",
  github: "https://github.com",
  gitlab: "https://gitlab.com",
  google: "https://accounts.google.com",
};

/** What to do with an installation that is in the database already. */
export type Existing = "join" | "separate" | "change";

/** Everything that is entered. It stays in this page until the last step. */
export interface Draft {
  /** Change the server of this folder, instead of installing one in another folder. */
  replace: boolean;
  database: Database;
  existing: Existing;
  key: string;
  folder: string;
  listen: string;
  publicUrl: string;
  name: string;
  main: (typeof MAIN)[number];
  more: ProviderId[];
  providers: Record<ProviderId, Provider>;
  adminExists: boolean;
  user: Omit<KeycloakUser, "url">;
  /** The user that was created in Keycloak. */
  created: string | null;
}

export function newDraft(start: Start): Draft {
  const provider = (id: ProviderId): Provider => ({ id, url: URLS[id], client_id: "", client_secret: "" });
  const { folder, port, name } = start.suggested;
  return {
    replace: false,
    database: { kind: "postgres", host: "localhost", port: 5432, name: "persuader", user: "", password: "", secure: false },
    existing: "join",
    key: "",
    folder,
    listen: `127.0.0.1:${port}`,
    publicUrl: `http://localhost:${port}`,
    name,
    main: "keycloak",
    more: [],
    providers: {
      keycloak: provider("keycloak"),
      entra: provider("entra"),
      github: provider("github"),
      gitlab: provider("gitlab"),
      google: provider("google"),
    },
    adminExists: true,
    user: { admin: "", admin_password: "", username: "", email: "", first_name: "", last_name: "", password: "" },
    created: null,
  };
}

/** The draft for the server that is set up in the folder already, or for a new one. */
export function withReplace(draft: Draft, start: Start, replace: boolean): Draft {
  const fresh = newDraft(start);
  if (!replace || !start.existing) {
    const { folder, listen, publicUrl, name, database } = fresh;
    return { ...draft, replace: false, folder, listen, publicUrl, name, database };
  }
  const listen = start.existing.listen ?? "127.0.0.1:8420";
  return {
    ...draft,
    replace: true,
    folder: start.folder,
    listen,
    publicUrl: `http://localhost:${listen.split(":").pop()}`,
    name: start.existing.name ?? fresh.name,
    database: start.existing.database ?? fresh.database,
  };
}

/** Whether the sign-in is taken over from the installation in the database. */
export const joins = (draft: Draft, found: Found | null) =>
  Boolean(found?.installation?.shared) && draft.existing === "join";

export const chosenProviders = (draft: Draft): Provider[] =>
  [draft.main, ...draft.more].map((id) => draft.providers[id]);

/** Where the provider sends the browser back to. */
export const callbackOf = (publicUrl: string, id: ProviderId) =>
  `${publicUrl.trim().replace(/\/+$/, "")}/auth/callback/${id}`;
