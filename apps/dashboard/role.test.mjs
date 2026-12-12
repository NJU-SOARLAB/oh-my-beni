import assert from "node:assert/strict";
import test from "node:test";
import { initialRole, reloadWithRole } from "./src/role.ts";

test("language reloads preserve the role of each tab and unrelated history state", () => {
  const tab = () => ({
    history: { state: { other: 42 }, replaceState(next) { this.state = next; } },
    location: {},
  });
  const guardian = tab();
  const debug = tab();
  for (const [page, role] of [[guardian, "guardian"], [debug, "debug"]]) {
    page.location.reload = () => { page.role = initialRole(page.history); };
    reloadWithRole(role, page);
    assert.equal(page.role, role);
    assert.equal(page.history.state.other, 42);
  }
  assert.equal(initialRole(guardian.history), "guardian");
});

test("a failed history write must not reload a guardian tab", () => {
  const page = {
    history: { replaceState() { throw new Error("blocked"); } },
    location: { reload() { assert.fail("unexpected reload"); } },
  };
  assert.throws(() => reloadWithRole("guardian", page), /blocked/);
});
