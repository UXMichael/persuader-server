// How each kind of thing looks, see also `MARKS` of @uxmichael/persuader-projects. The same color, icon and shape stand
// for a kind in the navigation, on pages and in lists, and in persuader-workbench. Red, amber and green are for states.
import { BookIcon, ChipIcon, Icon, PersonIcon, PlayIcon, PlugIcon, ProfileIcon, PuzzleIcon, type KindMark } from "@uxmichael/glut";
import { MARKS } from "@uxmichael/persuader-projects";

const KeyIcon = () => (
  <Icon>
    <circle cx="6.8" cy="13.2" r="3.3" />
    <path d="M9.2 10.8l7-7M13 7l2.6 2.6" />
  </Icon>
);

export const LOOKS = {
  ...MARKS,
  // For agents, whose family is persuader's own color.
  profile: { accent: "ember", icon: <ProfileIcon /> },
  person: { accent: "magenta", icon: <PersonIcon />, round: true },
  knowledge: { accent: "slate", icon: <BookIcon /> },
  extension: { accent: "slate", icon: <PuzzleIcon /> },
  plugin: { accent: "slate", icon: <PlugIcon /> },
  provider: { accent: "slate", icon: <KeyIcon /> },
  runner: { accent: "slate", icon: <PlayIcon /> },
  server: { accent: "slate", icon: <ChipIcon /> },
} satisfies Record<string, KindMark>;
