/** Pick a world thumbnail source: local cache first, remote image as fallback. */
export function worldThumbSource(
  local: string,
  remote: string,
  failedLocal: string | null,
  failedRemote: string | null,
): string {
  if (local && failedLocal !== local) {
    return local;
  }
  if (remote && failedRemote !== remote) {
    return remote;
  }
  return "";
}
