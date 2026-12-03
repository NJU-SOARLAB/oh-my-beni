export const LAUNCHER_BIN = "landlock-run";
export const LAUNCHER_FAILURE_EXIT = 125;
export function launcherPath() {
  return "/nonexistent/landlock-run";
}
export function grantArgs() {
  return [];
}
export function probe() {
  return "unusable";
}
