import type { ComponentProps, InputHTMLAttributes, TextareaHTMLAttributes } from "react";

import { Icon, type IconName } from "@/components/Icon";
import { useDraft } from "@/lib/useDraft";

const FIELD =
  "w-full min-w-0 rounded-lg border border-default-200 bg-content2 text-foreground outline-hidden transition-colors placeholder:text-foreground/35 focus:border-primary disabled:cursor-not-allowed disabled:opacity-50";

const SIZE = {
  md: "px-3 py-1.5 text-xs",
  lg: "px-3 py-2.5 text-sm",
} as const;

const WITH_ICON = { md: "py-1.5 pl-8 pr-3 text-xs", lg: "py-2.5 pl-9 pr-3 text-sm" } as const;

export function TextInput({
  size = "md",
  mono = false,
  icon,
  className = "",
  ...rest
}: Omit<InputHTMLAttributes<HTMLInputElement>, "size"> & {
  size?: keyof typeof SIZE;
  mono?: boolean;
  icon?: IconName;
}) {
  const input = (
    <input
      className={`${FIELD} ${icon ? WITH_ICON[size] : SIZE[size]} ${mono ? "font-mono" : ""} ${
        icon ? "" : className
      }`}
      {...rest}
    />
  );
  if (!icon) return input;
  return (
    <span className={`relative flex min-w-0 ${className}`}>
      <Icon
        name={icon}
        className="pointer-events-none absolute left-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-foreground/40"
      />
      {input}
    </span>
  );
}

export function TextArea({
  mono = false,
  className = "",
  ...rest
}: TextareaHTMLAttributes<HTMLTextAreaElement> & { mono?: boolean }) {
  return (
    <textarea
      className={`${FIELD} resize-y px-3 py-1.5 text-xs ${mono ? "font-mono" : ""} ${className}`}
      {...rest}
    />
  );
}

type Draft = { stored: string | undefined; onCommit: (value: string) => unknown };

/** A text box that saves when you leave it or press Enter, not on every keystroke. */
export function DraftInput({
  stored,
  onCommit,
  ...rest
}: Omit<ComponentProps<typeof TextInput>, "value" | "onChange" | "onBlur"> & Draft) {
  const draft = useDraft(stored, onCommit);
  return (
    <TextInput
      spellCheck={false}
      onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
      {...rest}
      {...draft}
    />
  );
}

/** `DraftInput` for several lines, where Enter starts a new one. */
export function DraftArea({
  stored,
  onCommit,
  ...rest
}: Omit<ComponentProps<typeof TextArea>, "value" | "onChange" | "onBlur"> & Draft) {
  return <TextArea spellCheck={false} {...rest} {...useDraft(stored, onCommit)} />;
}

/** A `DraftInput` with its label above. */
export function TextField({
  label,
  value,
  onCommit,
  type = "text",
  placeholder,
}: {
  label: string;
  value: string;
  onCommit: (value: string) => unknown;
  type?: string;
  placeholder?: string;
}) {
  return (
    <label className="flex flex-col gap-1">
      <span className="text-xs text-foreground/85">{label}</span>
      <DraftInput type={type} placeholder={placeholder} stored={value} onCommit={onCommit} />
    </label>
  );
}
