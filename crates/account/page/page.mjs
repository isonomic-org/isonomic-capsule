// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

// The wallet sign-in page of a test build. It speaks the engine's exchange,
// version 2 (docs/status/account.md): it reads v, id, return and state (and
// show, the code the window shows too), asks the engine what the connected
// wallet is to sign (/message), asks the person's own wallet for that one
// signature, and sends the browser back to the engine. A new wallet signs
// this computer's ID and becomes its owner; one that has an account lets
// this computer into it. The page loads nothing from the network and sends
// nothing anywhere else.

const ID = /^did:iso:[0-9a-f]{64}$/;
const RETURN = /^http:\/\/127\.0\.0\.1:([1-9][0-9]{0,4})\/callback$/;
const SHOW = /^[A-Z]{4}-[A-Z]{4}$/;
const STATE = /^[A-Za-z0-9_-]{16,200}$/;

/** The request in the page's address, or null when it is not one. */
export function readRequest(search) {
  const q = new URLSearchParams(search);
  for (const k of ["v", "id", "return", "state"]) if (q.getAll(k).length !== 1) return null;
  const [v, id, back, state] = ["v", "id", "return", "state"].map((k) => q.get(k));
  const port = RETURN.exec(back);
  if (v !== "2" || !ID.test(id) || !STATE.test(state) || !port || Number(port[1]) > 65535) return null;
  const show = q.get("show") ?? "";
  return { v: 2, id, back, state, show: SHOW.test(show) ? show : "" };
}

/** What the wallet signs, from the engine that serves this page. */
export async function message(fetch, { state }, wallet) {
  const got = await fetch(`/message?${new URLSearchParams({ state, wallet })}`);
  const told = got.ok ? await got.json() : {};
  if (typeof told.message === "string") return told.message;
  throw Object.assign(new Error("no message"), { why: told.why ?? "Isonomic didn't answer. Go back to it and start again." });
}

const hex = (text) => `0x${Array.from(new TextEncoder().encode(text), (b) => b.toString(16).padStart(2, "0")).join("")}`;

/** Where the browser goes next: the engine's own page on this computer. */
export function answer(request, values) {
  const url = new URL(request.back);
  url.searchParams.set("state", request.state);
  for (const [k, v] of Object.entries(values)) url.searchParams.set(k, v);
  return url.toString();
}

export async function connect(provider) {
  const got = await provider.request({ method: "eth_requestAccounts", params: [] });
  if (!Array.isArray(got) || !/^0x[0-9a-fA-F]{40}$/.test(got[0])) throw new Error("no address");
  return got[0].toLowerCase();
}

export async function sign(provider, wallet, request, text) {
  const proof = await provider.request({ method: "personal_sign", params: [hex(text), wallet] });
  // A longer signature is a contract wallet's, which the engine can't check.
  if (typeof proof !== "string" || !/^0x[0-9a-fA-F]{130}$/.test(proof)) throw new Error("unsupported wallet");
  return answer(request, { code: JSON.stringify({ v: request.v, way: "wallet", wallet, proof }) });
}

/** The page itself. `go` opens an address in this tab. */
export function start(window, go) {
  const document = window.document;
  const el = (id) => document.getElementById(id);
  const say = (text) => { el("say").textContent = text; };
  const show = (id, on) => { el(id).hidden = !on; };
  const request = readRequest(window.location.search);
  if (!request) return say("This link isn't complete. Go back to Isonomic and press Connect wallet again.");

  const wallets = new Map();
  const add = (id, name, provider) => {
    if (wallets.has(id) || [...wallets.values()].includes(provider)) return;
    wallets.set(id, provider);
    const b = document.createElement("button");
    b.textContent = `Connect ${name}`;
    b.addEventListener("click", () => run(provider));
    el("wallets").append(b);
    show("none", false);
  };
  window.addEventListener("eip6963:announceProvider", (e) => {
    const { info, provider } = e.detail ?? {};
    if (typeof info?.uuid === "string" && typeof provider?.request === "function") add(info.uuid, String(info.name).slice(0, 40), provider);
  });
  window.dispatchEvent(new window.Event("eip6963:requestProvider"));
  // Older wallets only put themselves here.
  window.setTimeout(() => {
    if (wallets.size === 0 && typeof window.ethereum?.request === "function") add("injected", "wallet", window.ethereum);
    if (wallets.size === 0) show("none", true);
  }, 300);

  let busy = false;
  async function run(provider) {
    if (busy) return;
    busy = true;
    try {
      say("Choose an address in your wallet.");
      const wallet = await connect(provider);
      say("Looking for your account.");
      const text = await message((url) => window.fetch(url), request, wallet);
      say(`Signing in with ${wallet}. Approve the message in your wallet. It costs nothing and moves nothing.`);
      go(await sign(provider, wallet, request, text));
    } catch (e) {
      say(e?.why ? e.why
        : e?.code === 4001 ? "You turned it down in your wallet. You can try again."
        : e?.message === "unsupported wallet" ? "This wallet can't be used yet. Try one that signs with its own key."
        : "Your wallet didn't answer as expected. Try again.");
    } finally {
      busy = false;
    }
  }
  el("id").textContent = request.id;
  el("code").textContent = request.show;
  show("match", request.show !== "");
  el("cancel").addEventListener("click", () => go(answer(request, { error: "access_denied" })));
  show("ask", true);
}
