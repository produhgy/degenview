import type { LargeAssetsEnv } from "./large-assets";

export interface Env extends LargeAssetsEnv {
  /** The static app (Workers Static Assets). Absent in unit tests. */
  ASSETS?: Fetcher;
  ACCESS_TEAM_DOMAIN?: string;
  ACCESS_AUD?: string;
  ALLOWED_ORIGINS?: string;
  EXTRA_HOSTS?: string;
  OANDA_ACCOUNT?: string;
  OANDA_PRACTICE?: string;
  RELAY_TOKEN?: string;
  ALPACA_KEY_ID?: string;
  ALPACA_SECRET?: string;
  OANDA_TOKEN?: string;
  CMC_KEY?: string;
  TIINGO_TOKEN?: string;
  TWELVEDATA_KEY?: string;
  BITPANDA_KEY?: string;
  /** The storage thread's D1 database for /sync/v1. */
  DB?: D1Database;
}
