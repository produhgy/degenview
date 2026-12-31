// The venues' keys, held as Worker secrets and written into a request only on its way out, so the
// page never holds them. The browser build (web/net, credentials.rs) puts `{{secret:NAME}}` where a
// key goes; each name is filled in only for the hosts it is bound to here, so a placeholder sent to
// any other host is refused rather than leaked.
import type { Env } from "./env";

export const SECRET_HOSTS: Readonly<Record<string, readonly string[]>> = {
  ALPACA_KEY_ID: ["data.alpaca.markets", "paper-api.alpaca.markets", "api.alpaca.markets", "stream.data.alpaca.markets"],
  ALPACA_SECRET: ["data.alpaca.markets", "paper-api.alpaca.markets", "api.alpaca.markets", "stream.data.alpaca.markets"],
  OANDA_TOKEN: ["api-fxpractice.oanda.com", "api-fxtrade.oanda.com", "stream-fxpractice.oanda.com", "stream-fxtrade.oanda.com"],
  CMC_KEY: ["pro-api.coinmarketcap.com"],
  TIINGO_TOKEN: ["api.tiingo.com"],
  TWELVEDATA_KEY: ["api.twelvedata.com"],
  BITPANDA_KEY: ["api.fusion.bitpanda.com"],
};

const PLACEHOLDER = /\{\{secret:([A-Z0-9_]+)\}\}/g;
const ENCODED = /%7B%7Bsecret:([A-Z0-9_]+)%7D%7D/gi;

export class SecretError extends Error {
  constructor(
    readonly code: "secret_not_allowed" | "secret_missing",
    readonly secret: string,
  ) {
    super(`${code}: ${secret}`);
  }
}

function value(env: Env, name: string, host: string): string {
  const hosts = SECRET_HOSTS[name];
  if (!hosts || !hosts.includes(host.toLowerCase())) throw new SecretError("secret_not_allowed", name);
  const secret = (env as unknown as Record<string, unknown>)[name];
  if (typeof secret !== "string" || secret === "") throw new SecretError("secret_missing", name);
  return secret;
}

/** `text` with every placeholder replaced by its secret, for a request to `host`. */
export function fill(text: string, host: string, env: Env): string {
  return text
    .replace(PLACEHOLDER, (_, name: string) => value(env, name, host))
    .replace(ENCODED, (_, name: string) => encodeURIComponent(value(env, name, host)));
}

/** Which bound secrets this Worker holds, for GET /relay/config. Names only. */
export function heldSecrets(env: Env): string[] {
  return Object.keys(SECRET_HOSTS).filter((name) => {
    const secret = (env as unknown as Record<string, unknown>)[name];
    return typeof secret === "string" && secret !== "";
  });
}
