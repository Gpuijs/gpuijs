// Dialog request ids are process-wide: the shell API and page-created file inputs share one
// host channel, so their outstanding ids must never collide.
let nextDialogRequest = 1;
export function allocateDialogRequest() {
  return nextDialogRequest++;
}
