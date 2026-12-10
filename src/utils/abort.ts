/**
 * Сентинельная ошибка отмены: та же конвенция, что у `fetch` и стандартных
 * Web API, поэтому её легко узнать через `isAbortError`.
 */
export function makeAbortError(): Error {
  if (typeof DOMException === 'function') {
    return new DOMException('Operation aborted', 'AbortError');
  }

  const err = new Error('Operation aborted');
  err.name = 'AbortError';
  return err;
}

export function isAbortError(err: unknown): boolean {
  return err instanceof Error && err.name === 'AbortError';
}
