import { useId } from "react";
import { useTranslation } from "react-i18next";

import { useMarketDataAutoRefresh } from "@/hooks/use-market-data-auto-refresh";
import { cn } from "@/lib/utils";
import { Label } from "@wealthfolio/ui/components/ui/label";
import { Switch } from "@wealthfolio/ui/components/ui/switch";

export function MarketDataRefreshToggle() {
  const id = useId();
  const { t } = useTranslation();
  const { enabled, isLoading, isSaving, setEnabled } = useMarketDataAutoRefresh();
  const label = enabled
    ? t("settings:market_data_page.auto_prices")
    : t("settings:market_data_page.manual_prices");
  const hint = enabled
    ? t("settings:market_data_page.auto_refresh_on_hint")
    : t("settings:market_data_page.auto_refresh_off_hint");

  return (
    <div className="flex shrink-0 items-center gap-2" title={hint}>
      <Label
        htmlFor={id}
        className={cn(
          "cursor-pointer text-xs font-medium whitespace-nowrap",
          enabled ? "text-muted-foreground" : "text-warning",
        )}
      >
        {label}
      </Label>
      <Switch
        id={id}
        checked={enabled}
        disabled={isLoading || isSaving}
        onCheckedChange={(checked) => setEnabled(checked)}
        aria-label={t("settings:market_data_page.auto_refresh_toggle")}
      />
    </div>
  );
}
