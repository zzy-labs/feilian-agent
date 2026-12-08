import { useEffect, useId, useRef, useState } from "react";
import { IconCheck, IconChevron } from "./Icons";

export interface DropdownOption<T extends string = string> {
  value: T;
  label: string;
  description?: string;
}

interface DropdownSelectProps<T extends string = string> {
  value: T;
  options: Array<DropdownOption<T>>;
  onChange: (next: T) => void;
  ariaLabel?: string;
  prefix?: string;
  direction?: "up" | "down";
  variant?: "pill" | "field";
  disabled?: boolean;
}

export function DropdownSelect<T extends string = string>({
  value,
  options,
  onChange,
  ariaLabel,
  prefix,
  direction = "down",
  variant = "field",
  disabled = false,
}: DropdownSelectProps<T>) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const menuId = useId();

  useEffect(() => {
    if (!open) return;
    function onDocMouseDown(ev: MouseEvent) {
      if (rootRef.current && !rootRef.current.contains(ev.target as Node)) {
        setOpen(false);
      }
    }
    function onKeyDown(ev: KeyboardEvent) {
      if (ev.key === "Escape") {
        setOpen(false);
      }
    }
    document.addEventListener("mousedown", onDocMouseDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onDocMouseDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const current = options.find((opt) => opt.value === value) ?? options[0];

  return (
    <div className="dropdown" ref={rootRef}>
      <button
        type="button"
        className={
          variant === "pill"
            ? `btn btn--pill dropdown__trigger dropdown__trigger--pill ${open ? "is-open" : ""}`
            : `dropdown__trigger dropdown__trigger--field ${open ? "is-open" : ""}`
        }
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
        aria-label={ariaLabel}
        disabled={disabled}
        onClick={() => setOpen((v) => !v)}
      >
        <span className="dropdown__label">
          {prefix && <span className="dropdown__prefix">{prefix}</span>}
          <span>{current?.label ?? value}</span>
        </span>
        <span className={`dropdown__chevron ${open ? "is-open" : ""}`}>
          <IconChevron size={14} />
        </span>
      </button>

      {open && (
        <div
          id={menuId}
          role="listbox"
          aria-label={ariaLabel}
          className={`dropdown__menu ${
            direction === "up" ? "dropdown__menu--up" : "dropdown__menu--down"
          }`}
        >
          {options.map((opt) => {
            const active = opt.value === value;
            return (
              <button
                key={opt.value}
                type="button"
                role="option"
                aria-selected={active}
                className={`dropdown__option ${active ? "is-active" : ""}`}
                onClick={() => {
                  onChange(opt.value);
                  setOpen(false);
                }}
              >
                <span className="dropdown__option-main">
                  <span className="dropdown__option-label">{opt.label}</span>
                  {opt.description && (
                    <span className="dropdown__option-desc">{opt.description}</span>
                  )}
                </span>
                {active && (
                  <span className="dropdown__option-check">
                    <IconCheck size={14} />
                  </span>
                )}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
