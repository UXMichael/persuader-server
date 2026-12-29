import { ArrowLeftIcon, TextLink } from "@uxmichael/glut";
import { navigate } from "./hooks";

/** Above a page: back to the list it belongs to. */
export function BackLink({ to, children }: { to: string; children: string }) {
  return (
    <TextLink className="back" icon={<ArrowLeftIcon />} onClick={() => navigate(to)}>
      {children}
    </TextLink>
  );
}
