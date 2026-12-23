import { useCallback } from "react";

import { useUpdatePortfolioMutation } from "@/hooks/use-calculate-portfolio";
import { useMarketDataAutoRefresh } from "@/hooks/use-market-data-auto-refresh";
import { useSyncMarketDataMutation } from "@/hooks/use-sync-market-data";

export function useMarketDataRefreshAction() {
  const { enabled } = useMarketDataAutoRefresh();
  const { mutate: updatePortfolio, isPending: isUpdating } = useUpdatePortfolioMutation();
  const { mutate: fetchAllData, isPending: isFetchingAll } = useSyncMarketDataMutation(true);

  const refresh = useCallback(() => {
    if (enabled) {
      updatePortfolio();
    } else {
      fetchAllData(undefined);
    }
  }, [enabled, fetchAllData, updatePortfolio]);

  return {
    autoRefreshEnabled: enabled,
    isPending: isUpdating || isFetchingAll,
    refresh,
  };
}
