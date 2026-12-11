// The desktop build and Vitest use the Tauri platform. `vite build --mode web` resolves
// `./edition` to `edition.web.ts` instead (vite.config.ts).
export { tauriPlatform as platform } from "./tauri";
