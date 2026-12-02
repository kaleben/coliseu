import en from "./locales/en.json";

export type Lang = "pt" | "en";
export type LangPref = "auto" | Lang;

const KEY = "coliseu-lang";
const catalogs: Record<Lang, Record<string, string>> = { pt: {}, en };

function readPref(): LangPref {
  try {
    const v = localStorage.getItem(KEY);
    return v === "pt" || v === "en" ? v : "auto";
  } catch {
    return "auto";
  }
}

const systemLang = (): Lang => ((navigator.languages?.[0] ?? navigator.language ?? "").toLowerCase().startsWith("pt") ? "pt" : "en");
const resolve = (p: LangPref): Lang => (p === "auto" ? systemLang() : p);

let pref = readPref();
let lang = resolve(pref);
let version = 0;
const listeners = new Set<(lang: Lang) => void>();
document.documentElement.lang = lang === "pt" ? "pt-BR" : "en";

export const langPref = () => pref;
export const currentLang = () => lang;
export const locale = () => (lang === "pt" ? "pt-BR" : "en-US");

export function setLangPref(p: LangPref) {
  if (p === pref) return;
  try {
    if (p === "auto") localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, p);
  } catch {
    return;
  }
  pref = p;
  const next = resolve(p);
  if (next === lang) return;
  lang = next;
  version++;
  document.documentElement.lang = lang === "pt" ? "pt-BR" : "en";
  listeners.forEach((fn) => fn(lang));
}

export function onLangChange(fn: (lang: Lang) => void) {
  listeners.add(fn);
}

export function localized<T extends object>(build: () => T): T {
  let cache = build();
  let at = version;
  const cur = () => {
    if (at !== version) {
      cache = build();
      at = version;
    }
    return cache as object;
  };
  return new Proxy((Array.isArray(cache) ? [] : {}) as T, {
    get: (_, k) => Reflect.get(cur(), k),
    has: (_, k) => Reflect.has(cur(), k),
    ownKeys: () => Reflect.ownKeys(cur()),
    getOwnPropertyDescriptor: (_, k) => {
      const d = Reflect.getOwnPropertyDescriptor(cur(), k);
      return d && k !== "length" ? { ...d, configurable: true } : d;
    },
  });
}

export function t(pt: string, vars?: Record<string, string | number>): string {
  const s = catalogs[lang][pt] ?? pt;
  return vars ? s.replace(/\{(\w+)\}/g, (m, k: string) => (k in vars ? String(vars[k]) : m)) : s;
}
