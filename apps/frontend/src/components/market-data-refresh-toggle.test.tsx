import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";

import { MarketDataRefreshToggle } from "./market-data-refresh-toggle";

const mocks = vi.hoisted(() => ({
  enabled: true,
  loading: false,
  saving: false,
  setEnabled: vi.fn(),
}));

vi.mock("@/hooks/use-market-data-auto-refresh", () => ({
  useMarketDataAutoRefresh: () => ({
    enabled: mocks.enabled,
    isLoading: mocks.loading,
    isSaving: mocks.saving,
    setEnabled: mocks.setEnabled,
  }),
}));

beforeEach(() => {
  vi.clearAllMocks();
  mocks.enabled = true;
  mocks.loading = false;
  mocks.saving = false;
});

it("shows the automatic state and pauses it", () => {
  render(<MarketDataRefreshToggle />);
  expect(screen.getByText("Auto prices")).toBeInTheDocument();
  const toggle = screen.getByRole("switch", { name: "Automatically refresh prices" });
  expect(toggle).toBeChecked();
  fireEvent.click(toggle);
  expect(mocks.setEnabled).toHaveBeenCalledExactlyOnceWith(false);
});

it("keeps the paused session state visible", () => {
  mocks.enabled = false;
  render(<MarketDataRefreshToggle />);
  expect(screen.getByText("Manual prices")).toBeInTheDocument();
  expect(screen.getByTitle(/paused for this session/i)).toBeInTheDocument();
});

it("locks the control while the runtime update is pending", () => {
  mocks.saving = true;
  render(<MarketDataRefreshToggle />);
  expect(screen.getByRole("switch", { name: "Automatically refresh prices" })).toHaveAttribute(
    "aria-disabled",
    "true",
  );
});
