const PATHS = {
  back: "M13 8H3M7 4 3 8l4 4",
  folder: "M1.5 12.5v-9h4l1.5 2h7.5v7z",
  server: "M2 2.5h12v4.5H2zM2 9h12v4.5H2zM4.5 4.75h.01M4.5 11.25h.01M8.5 4.75H12M8.5 11.25H12",
  computer: "M2.5 3h11v7.5h-11zM1 13h14",
  upload: "M3 8h10M9 4l4 4-4 4",
  download: "M13 8H3M7 4 3 8l4 4",
  expand: "m4 10 4-4 4 4",
  lock: "M3.5 7h9v7h-9zM5.5 7V4.5a2.5 2.5 0 0 1 5 0V7",
  unlock: "M3.5 7h9v7h-9zM5.5 7V4.5a2.5 2.5 0 0 1 4.8-1",
  close: "m4 4 8 8m0-8-8 8",
  add: "M8 3v10M3 8h10",
  settings: "M2 4.5h6M11.5 4.5H14M2 11.5h2.5M8 11.5h6M9.75 6.25a1.75 1.75 0 1 0 0-3.5 1.75 1.75 0 0 0 0 3.5zM6.25 13.25a1.75 1.75 0 1 0 0-3.5 1.75 1.75 0 0 0 0 3.5z",
  help: "M8 14.5a6.5 6.5 0 1 0 0-13 6.5 6.5 0 0 0 0 13zM6 6.2a2 2 0 1 1 3 1.7c-.7.4-1 .8-1 1.4M8 11.3h.01",
  person: "M8 7.5a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM2.5 14c0-3 2.3-4.5 5.5-4.5s5.5 1.5 5.5 4.5",
  play: "M5 3v10l8-5z",
  stop: "M4 4h8v8H4z",
  copy: "M5.5 5.5h8v8h-8zM10.5 5.5v-3h-8v8h3",
  check: "m3 8.5 3.2 3.2L13 5",
};

export type IconName = keyof typeof PATHS;

export const Icon = ({ name }: { name: IconName }) => (
  <svg className={`icon icon-${name}`} viewBox="0 0 16 16" aria-hidden="true">
    <path d={PATHS[name]} />
  </svg>
);
