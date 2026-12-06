/**
 * Maps `items` through `task` with at most `limit` tasks in flight, preserving order.
 *
 * Structured: every started task settles before this returns. If a task rejects
 * (a defect), no new tasks start and the first rejection is rethrown after the
 * in-flight ones settle.
 */
export async function mapBounded<T, R>(
  items: readonly T[],
  limit: number,
  task: (item: T) => Promise<R>,
): Promise<R[]> {
  if (!Number.isInteger(limit) || limit < 1) {
    throw new RangeError('limit must be a positive integer')
  }
  const results = new Array<R>(items.length)
  // One iterator shared by every worker: each `next()` claims the next unclaimed item.
  const pending = items.entries()
  let failure: { readonly cause: unknown } | undefined
  const worker = async (): Promise<void> => {
    for (const [index, item] of pending) {
      if (failure !== undefined) {
        return
      }
      try {
        results[index] = await task(item)
      } catch (cause) {
        failure ??= { cause }
      }
    }
  }
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker))
  if (failure !== undefined) {
    throw failure.cause
  }
  return results
}
