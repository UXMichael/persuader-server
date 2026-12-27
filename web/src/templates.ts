// Starting points for a new profile. A profile is a part of persuader's config file.
import type { Key } from "./i18n";

export interface Template {
  id: string;
  name: Key;
  description: Key;
  config: object;
}

export const TEMPLATES: Template[] = [
  { id: "empty", name: "template.empty.name", description: "template.empty.description", config: {} },
  {
    id: "planning",
    name: "template.planning.name",
    description: "template.planning.description",
    // Answers and plans without editing files.
    config: { "chat-mode": "ask", "agent-tools": true },
  },
  {
    id: "development",
    name: "template.development.name",
    description: "template.development.description",
    config: {
      "chat-mode": "code",
      "auto-commits": true,
      mcp_servers: {
        // GitHub registers no clients by itself: it needs an OAuth app, whose secret is in an environment variable.
        github: {
          url: "https://api.githubcopilot.com/mcp/",
          oauth: { client_id: "<client id>", client_secret_env: "GITHUB_MCP_CLIENT_SECRET" },
        },
        gitlab: { url: "https://gitlab.com/api/v4/mcp", oauth: true },
      },
    },
  },
];
