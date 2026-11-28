import { QueryClient } from "@tanstack/react-query";

/** Hosted requests follow browser network availability without blind retries. */
export function createSparrowQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: { retry: false, refetchOnWindowFocus: false, networkMode: "online" },
      mutations: { networkMode: "online" },
    },
  });
}
