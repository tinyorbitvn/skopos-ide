// The desktop build and Vitest use the Tauri transport. `vite build --mode web` resolves
// `./edition` to `edition.web.ts` instead (vite.config.ts), so each bundle holds one.
export { tauriTransport as transport } from "./tauri";
