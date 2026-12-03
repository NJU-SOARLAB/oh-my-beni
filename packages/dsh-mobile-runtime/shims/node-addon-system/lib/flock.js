/**
 * Single-process pure-JS flock shim for iOS embedded NodeMobile DSH runtime.
 * Inside the iOS App sandbox only a single NodeMobile DSH runtime accesses DSH_HOME.
 */
export async function tryLockExclusive(_fd) {
  return;
}
