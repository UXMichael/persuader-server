// A persuader tool on this computer wants to use the account. See src/auth/device.rs of the server.
import { Approval, Notice, Panel } from "@uxmichael/glut";
import { useState } from "react";
import { goTo, grantDevice, type ApiFailure, type Me } from "../api";
import { asFailure, navigate, useFailureText } from "../hooks";
import { useTexts } from "../i18n";

/** What the tool has put into the address, or null when something is missing or wrong. */
export function readRequest(parameters: URLSearchParams) {
  const name = parameters.get("name")?.trim().slice(0, 80);
  const state = parameters.get("state");
  const challenge = parameters.get("challenge");
  const port = parameters.get("port") ?? "";
  if (!name || !state || challenge?.length !== 43) return null;
  if (!/^\d{4,5}$/.test(port) || Number(port) < 1024 || Number(port) > 65535) return null;
  return { name, state, challenge, port };
}

export function ConnectPage({ me, parameters }: { me: Me; parameters: URLSearchParams }) {
  const t = useTexts();
  const word = useFailureText();
  const [failure, setFailure] = useState<ApiFailure | null>(null);
  const request = readRequest(parameters);
  if (!request) {
    return (
      <Panel className="page--narrow" title={t("connect.title")}>
        <Notice kind="danger" title={t("connect.wrong")} />
      </Panel>
    );
  }
  const decide = async (answer: string) => {
    if (answer !== "allow") return navigate("/", { replace: true });
    try {
      const { code } = await grantDevice(request.name, request.challenge);
      // Always to this computer; only the port comes from the address.
      const back = new URLSearchParams({ code, state: request.state });
      goTo(`http://127.0.0.1:${request.port}/callback?${back}`);
    } catch (error) {
      setFailure(asFailure(error));
    }
  };
  return (
    <Panel className="page--narrow">
      {failure && <Notice kind="danger" title={word(failure)} />}
      <Approval
        label={t("connect.title")}
        title={t("connect.question", { name: request.name })}
        note={t("connect.note", { account: me.email ?? me.name })}
        actions={[
          { id: "allow", label: t("connect.allow"), variant: "primary" },
          { id: "deny", label: t("connect.deny") },
        ]}
        onDecide={(answer) => void decide(answer)}
      />
    </Panel>
  );
}
