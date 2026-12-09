// Vite handles these imports at build time; TypeScript 7 checks side-effect imports by
// default and would otherwise reject every stylesheet.
declare module "*.css";
declare module "*.svg";
