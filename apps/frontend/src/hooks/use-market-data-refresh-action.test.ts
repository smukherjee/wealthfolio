// @vitest-environment jsdom
import { act, renderHook } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";

import { useMarketDataRefreshAction } from "./use-market-data-refresh-action";

const mocks = vi.hoisted(() => ({
  enabled: true,
  update: vi.fn(),
  fetchAll: vi.fn(),
  updating: false,
  fetching: false,
}));

vi.mock("@/hooks/use-market-data-auto-refresh", () => ({
  useMarketDataAutoRefresh: () => ({ enabled: mocks.enabled }),
}));

vi.mock("@/hooks/use-calculate-portfolio", () => ({
  useUpdatePortfolioMutation: () => ({ mutate: mocks.update, isPending: mocks.updating }),
}));

vi.mock("@/hooks/use-sync-market-data", () => ({
  useSyncMarketDataMutation: () => ({ mutate: mocks.fetchAll, isPending: mocks.fetching }),
}));

beforeEach(() => {
  vi.clearAllMocks();
  mocks.enabled = true;
  mocks.updating = false;
  mocks.fetching = false;
});

it("uses the incremental portfolio update in automatic mode", () => {
  const { result } = renderHook(() => useMarketDataRefreshAction());
  act(() => result.current.refresh());
  expect(mocks.update).toHaveBeenCalledOnce();
  expect(mocks.fetchAll).not.toHaveBeenCalled();
});

it("fetches full history for all assets in manual mode", () => {
  mocks.enabled = false;
  const { result } = renderHook(() => useMarketDataRefreshAction());
  expect(result.current.autoRefreshEnabled).toBe(false);
  act(() => result.current.refresh());
  expect(mocks.fetchAll).toHaveBeenCalledExactlyOnceWith(undefined);
  expect(mocks.update).not.toHaveBeenCalled();
});

it("reports either refresh operation as pending", () => {
  mocks.fetching = true;
  const { result } = renderHook(() => useMarketDataRefreshAction());
  expect(result.current.isPending).toBe(true);
});
