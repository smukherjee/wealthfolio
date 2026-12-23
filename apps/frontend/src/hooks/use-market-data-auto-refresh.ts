import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import i18n from "i18next";

import { getMarketDataAutoRefresh, setMarketDataAutoRefresh } from "@/adapters";
import { QueryKeys } from "@/lib/query-keys";
import { useToast } from "@wealthfolio/ui/components/ui/use-toast";

const queryKey = [QueryKeys.MARKET_DATA_AUTO_REFRESH];

export function useMarketDataAutoRefresh() {
  const queryClient = useQueryClient();
  const { toast } = useToast();
  const query = useQuery({
    queryKey,
    queryFn: getMarketDataAutoRefresh,
    refetchOnMount: "always",
  });
  const mutation = useMutation({
    mutationFn: setMarketDataAutoRefresh,
    onSuccess: (_data, enabled) => {
      queryClient.setQueryData(queryKey, enabled);
    },
    onError: (error: Error) => {
      toast({
        title: i18n.t("settings:market_data_page.auto_refresh_update_failed"),
        description: error.message,
        variant: "destructive",
      });
    },
  });

  return {
    enabled: query.data ?? true,
    isLoading: query.isLoading,
    isSaving: mutation.isPending,
    setEnabled: mutation.mutate,
  };
}
