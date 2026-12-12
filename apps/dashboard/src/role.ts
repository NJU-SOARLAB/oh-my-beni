import type { UiRole } from "./api";

// A language change reloads every tab on this daemon. Keep each tab's role
// on its own history entry, even when browser storage is unavailable.
export function initialRole(history: History): UiRole {
  return history.state?.ohmybeniRole === "guardian" ? "guardian" : "debug";
}

export function reloadWithRole(role: UiRole, page: Pick<Window, "history" | "location">): void {
  // If replaceState fails, do not reload into a potentially different role.
  page.history.replaceState({ ...page.history.state, ohmybeniRole: role }, "");
  page.location.reload();
}
