type Result<T> = { ok: true; value: T } | { ok: false; error: unknown };

interface Read<T> {
  pending: boolean;
  result: Promise<Result<T>>;
}

/**
 * Share a pending read when requested. A forced read or a native event takes
 * precedence over older calls, both when committing state and returning it to callers.
 */
export function createLatestRead<T>() {
  let latest: Read<T> | undefined;

  return {
    accept(value: T) {
      latest = { pending: false, result: Promise.resolve({ ok: true, value }) };
    },
    async read(
      load: () => Promise<T>,
      commit: (value: T) => void,
      join: boolean,
      onFailure?: (error: unknown) => void,
    ): Promise<T> {
      let request = latest;
      if (!join || !request?.pending) {
        const next: Read<T> = {
          pending: true,
          result: Promise.resolve()
            .then(load)
            .then(
              (value) => {
                next.pending = false;
                if (latest === next) commit(value);
                return { ok: true, value };
              },
              (error: unknown) => {
                next.pending = false;
                if (latest === next) onFailure?.(error);
                return { ok: false, error };
              },
            ),
        };
        latest = request = next;
      }

      for (;;) {
        const result = await request.result;
        if (latest && latest !== request) {
          request = latest;
          continue;
        }
        if (result.ok) return result.value;
        throw result.error;
      }
    },
  };
}
