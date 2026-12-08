import type { SVGProps } from "react";

type IconProps = SVGProps<SVGSVGElement> & { size?: number };

function Svg({ size = 16, children, ...rest }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 20 20"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.7}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      {...rest}
    >
      {children}
    </svg>
  );
}

export function IconNewChat(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M11 3.5H5.2A2.2 2.2 0 0 0 3 5.7v9.1A2.2 2.2 0 0 0 5.2 17h9.1a2.2 2.2 0 0 0 2.2-2.2V9" />
      <path d="M14.8 3.2a1.6 1.6 0 0 1 2.2 2.2L10 12.4 7.2 13l.6-2.8 7-7Z" />
    </Svg>
  );
}

export function IconSearch(props: IconProps) {
  return (
    <Svg {...props}>
      <circle cx="9" cy="9" r="5.5" />
      <path d="m13.3 13.3 3.7 3.7" />
    </Svg>
  );
}

export function IconSidebar(props: IconProps) {
  return (
    <Svg {...props}>
      <rect x="3" y="3.5" width="14" height="13" rx="2.5" />
      <path d="M8.5 3.5v13" />
    </Svg>
  );
}

export function IconSkills(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="m10 2.8 1.6 3.9 3.9 1.6-3.9 1.6-1.6 3.9-1.6-3.9L4.5 8.3l3.9-1.6 1.6-3.9Z" />
      <path d="m15.2 13.2.7 1.7 1.7.7-1.7.7-.7 1.7-.7-1.7-1.7-.7 1.7-.7.7-1.7Z" />
    </Svg>
  );
}

export function IconMemory(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M4.5 4.5h9.5a2 2 0 0 1 2 2v9.5H6.5a2 2 0 0 1-2-2v-9.5Z" />
      <path d="M4.5 14a2 2 0 0 1 2-2H16" />
      <path d="M8 7.5h4.5" />
    </Svg>
  );
}

export function IconTasks(props: IconProps) {
  return (
    <Svg {...props}>
      <circle cx="10" cy="10.5" r="6.5" />
      <path d="M10 7v3.8l2.5 1.5" />
    </Svg>
  );
}

export function IconSettings(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M4 6h3M11 6h5M4 10h8M16 10h0M4 14h2M10 14h6" />
      <circle cx="9" cy="6" r="1.7" />
      <circle cx="14" cy="10" r="1.7" />
      <circle cx="8" cy="14" r="1.7" />
    </Svg>
  );
}

export function IconTerminal(props: IconProps) {
  return (
    <Svg {...props}>
      <rect x="2.5" y="3.5" width="15" height="13" rx="2.5" />
      <path d="m6.5 8.2 2.4 2-2.4 2" />
      <path d="M10.5 12.3h3.2" />
    </Svg>
  );
}

export function IconFile(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M6 3h5.5L15 6.5V16a1.5 1.5 0 0 1-1.5 1.5h-7A1.5 1.5 0 0 1 5 16V4.5A1.5 1.5 0 0 1 6 3Z" />
      <path d="M11.5 3v3.5H15" />
    </Svg>
  );
}

export function IconEdit(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M13.5 3.8a1.7 1.7 0 0 1 2.4 2.4L8 14.1l-3.3.7.7-3.3 8.1-7.7Z" />
      <path d="M4 17h12" />
    </Svg>
  );
}

export function IconGlobe(props: IconProps) {
  return (
    <Svg {...props}>
      <circle cx="10" cy="10" r="6.8" />
      <path d="M3.5 10h13M10 3.2c2 2.2 2 11.4 0 13.6M10 3.2c-2 2.2-2 11.4 0 13.6" />
    </Svg>
  );
}

export function IconCheck(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="m4.5 10.5 3.6 3.5L15.5 6" />
    </Svg>
  );
}

export function IconAlert(props: IconProps) {
  return (
    <Svg {...props}>
      <circle cx="10" cy="10" r="6.8" />
      <path d="M10 6.8v3.8M10 13.3v.2" />
    </Svg>
  );
}

export function IconChevron(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="m6.5 8 3.5 3.5L13.5 8" />
    </Svg>
  );
}

export function IconCopy(props: IconProps) {
  return (
    <Svg {...props}>
      <rect x="7" y="7" width="9" height="9" rx="1.8" />
      <path d="M5 13H4.8A1.8 1.8 0 0 1 3 11.2V4.8A1.8 1.8 0 0 1 4.8 3h6.4A1.8 1.8 0 0 1 13 4.8V5" />
    </Svg>
  );
}

export function IconSend(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M10 15.5V4.5" />
      <path d="m5.5 9 4.5-4.5L14.5 9" />
    </Svg>
  );
}

export function IconTrash(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M4.5 6h11" />
      <path d="M8 6V4.4A1.2 1.2 0 0 1 9.2 3.2h1.6A1.2 1.2 0 0 1 12 4.4V6" />
      <path d="M6.2 6l.7 9.4a1.4 1.4 0 0 0 1.4 1.3h3.4a1.4 1.4 0 0 0 1.4-1.3L13.8 6" />
    </Svg>
  );
}

export function IconWand(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M4 16 14.5 5.5a1.5 1.5 0 0 1 2.1 2.1L6.1 18.1 4 16Z" />
      <path d="m12 8 2 2" />
      <path d="M5.5 4.5v2M4.5 5.5h2M15.5 13v2M14.5 14h2" />
    </Svg>
  );
}

export function IconShield(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M10 3.2 16 5.6v4.6c0 3.7-2.6 6.4-6 7.5-3.4-1.1-6-3.8-6-7.5V5.6l6-2.4Z" />
      <path d="m7.6 10.3 1.7 1.7 3.4-3.6" />
    </Svg>
  );
}

export function IconMessage(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M4.5 5.2A2.2 2.2 0 0 1 6.7 3h6.6a2.2 2.2 0 0 1 2.2 2.2v6.6a2.2 2.2 0 0 1-2.2 2.2H8.5L5 17v-3h-.3A2.2 2.2 0 0 1 2.5 11.8" />
    </Svg>
  );
}
