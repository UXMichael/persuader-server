// Choosing files, and showing texts from files that others wrote.
import { Button, PlusIcon } from "@uxmichael/glut";
import { useRef } from "react";
import { useTexts } from "./i18n";

/** For the button whose action is under way. It keeps the focus, so it is not disabled. */
export const LOADING = { state: "loading" } as const;

/** React does not know this attribute: the user chooses a folder instead of files. */
const FOLDER = { webkitdirectory: "" };

/** Shows characters that hide something or change the direction of the text: the values come from others. */
export const visible = (text: string) =>
  text.replace(
    /[\u0000-\u0009\u000b-\u001f\u007f-\u009f\u00ad\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g,
    (char) => `\\u${char.charCodeAt(0).toString(16).padStart(4, "0")}`,
  );

export const toBase64 = (file: File) =>
  new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    // data:<type>;base64,<content>
    reader.onload = () => resolve((reader.result as string).split(",")[1] ?? "");
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });

/** A button that lets the user choose a file, or with `folder` all files of a folder. */
export function FileButton(props: {
  label: string;
  name?: string;
  primary?: boolean;
  disabled: boolean;
  /** Set while the files of this button are on their way: says so instead of `label`. */
  uploading?: boolean;
  folder?: boolean;
  /** Endings of the files, `.wasm`. */
  accept?: string;
  onChoose: (files: File[]) => void;
}) {
  const { label, name = label, primary, disabled, uploading, folder, accept, onChoose } = props;
  const t = useTexts();
  const input = useRef<HTMLInputElement>(null);
  return (
    <>
      <input
        ref={input}
        type="file"
        multiple={folder}
        hidden
        accept={accept}
        {...(folder && FOLDER)}
        aria-label={name}
        onChange={(event) => {
          const chosen = [...(event.target.files ?? [])];
          // The same choice can be made again.
          event.target.value = "";
          if (chosen.length > 0) onChoose(chosen);
        }}
      />
      <Button
        small={!primary}
        variant={primary ? "primary" : undefined}
        purpose={primary ? "start" : undefined}
        icon={primary && <PlusIcon />}
        aria-label={name}
        {...(uploading ? LOADING : { disabled })}
        onClick={() => input.current?.click()}
      >
        {uploading ? t("uploading") : label}
      </Button>
    </>
  );
}
