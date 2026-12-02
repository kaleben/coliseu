import { bindPanelResize } from "./files";
import { locale, localized, onLangChange, t } from "./i18n";
import { icon } from "./icons";
import { esc } from "./labels";
import { api, type Group } from "./transport";

type Kind = "text" | "todo" | "heading" | "bullet";

interface Block {
  id: string;
  type: Kind;
  text: string;
  done?: boolean;
}

interface Page {
  id: string;
  title: string;
  blocks: Block[];
  updatedAt: number;
  chat?: string;
  chatTitle?: string;
}

interface Book {
  pages: Page[];
}

export interface Chat {
  id: string;
  title: string;
}

export interface NotesHost {
  groups(): Group[];
  chats(groupId: string): Chat[];
  activeGroupId(): string | undefined;
  activeChatId(): string | undefined;
  toast(msg: string): void;
  confirm(html: string): Promise<boolean>;
  onResize(): void;
}

const GENERAL = "geral";
const OPEN_KEY = "coliseu-notes-open";
const CLOSED_KEY = "coliseu-notes-closed";

let host: NotesHost;
let root: HTMLElement;
let open: { book: string; id: string } | null = null;
const closed = new Set<string>(readClosed());
const books = new Map<string, Book>();
const loading = new Set<string>();
const timers = new Map<string, ReturnType<typeof setTimeout>>();

function read(k: string) {
  try {
    return localStorage.getItem(k);
  } catch {
    return null;
  }
}

function store(k: string, v: string) {
  try {
    localStorage.setItem(k, v);
  } catch {
    return;
  }
}

function readClosed(): string[] {
  try {
    const v = JSON.parse(read(CLOSED_KEY) ?? "[]");
    return Array.isArray(v) ? v : [];
  } catch {
    return [];
  }
}

const COMMANDS: { type: Kind; label: string; hint: string; keys: string[]; ic: Parameters<typeof icon>[0] }[] = localized(() => [
  { type: "text", label: t("Texto"), hint: t("Escrever normalmente"), keys: ["texto", "text", "p"], ic: "file" },
  { type: "todo", label: t("Tarefa"), hint: t("Caixinha para ticar"), keys: ["todo", "tarefa", "check", "task"], ic: "todo" },
  { type: "heading", label: t("Título"), hint: t("Seção em destaque"), keys: ["titulo", "título", "h1", "heading", "title"], ic: "caseSensitive" },
  { type: "bullet", label: t("Lista"), hint: t("Item com marcador"), keys: ["lista", "bullet", "ul", "item", "list"], ic: "menu" },
]);

const SHORTCUTS: [RegExp, Kind][] = [
  [/^\[ ?\] /, "todo"],
  [/^# /, "heading"],
  [/^[-*] /, "bullet"],
];

let assocOpen = false;
let menu: { block: string; items: typeof COMMANDS; index: number } | null = null;

const uid = () => Math.random().toString(36).slice(2, 10);
const block = (type: Kind, text = ""): Block => ({ id: uid(), type, text, ...(type === "todo" ? { done: false } : {}) });

function ago(ts: number) {
  const s = Math.round((Date.now() - ts) / 1000);
  if (s < 60) return t("agora");
  if (s < 3600) return t("{n} min", { n: Math.round(s / 60) });
  if (s < 86400) return t("{n} h", { n: Math.round(s / 3600) });
  return new Date(ts).toLocaleDateString(locale(), { day: "2-digit", month: "short" });
}

function normalize(raw: unknown): Page | null {
  const p = raw as Partial<Page> & { body?: string; items?: { text: string; done: boolean }[] };
  if (!p || typeof p.id !== "string") return null;
  let blocks = Array.isArray(p.blocks) ? p.blocks : [];
  if (!blocks.length) {
    const lines = (p.body ?? "").split("\n").filter((l) => l.trim());
    blocks = [...lines.map((l) => block("text", l)), ...(p.items ?? []).map((i) => ({ ...block("todo", i.text), done: i.done }))];
  }
  return {
    id: p.id,
    title: p.title ?? "",
    blocks: blocks.length ? blocks : [block("text")],
    updatedAt: p.updatedAt ?? Date.now(),
    ...(p.chat ? { chat: p.chat, chatTitle: p.chatTitle } : {}),
  };
}

async function load(id: string) {
  if (books.has(id) || loading.has(id) || !api.notesGet) return;
  loading.add(id);
  try {
    const raw = (await api.notesGet(id)) as { pages?: unknown[] };
    books.set(id, { pages: (Array.isArray(raw.pages) ? raw.pages : []).map(normalize).filter((p): p is Page => !!p) });
  } catch (e) {
    books.set(id, { pages: [] });
    host.toast(t("Não deu para ler as notas: {error}", { error: String(e) }));
  } finally {
    loading.delete(id);
    renderNotes();
  }
}

function save(id: string) {
  if (!api.notesSave) return;
  clearTimeout(timers.get(id));
  timers.set(
    id,
    setTimeout(() => {
      timers.delete(id);
      const b = books.get(id);
      if (b) api.notesSave!(id, b).catch((e) => host.toast(t("Não deu para salvar as notas: {error}", { error: String(e) })));
    }, 300),
  );
}

const current = () => (open ? books.get(open.book)?.pages.find((p) => p.id === open!.id) : undefined);

function touch(p: Page) {
  p.updatedAt = Date.now();
  if (open) save(open.book);
}

const isEmpty = (p: Page) => !p.title.trim() && p.blocks.every((b) => !b.text.trim());

export function notesOpen() {
  return !!root && !root.hidden;
}

export function toggleNotes(show = !notesOpen()) {
  root.hidden = !show;
  document.body.classList.toggle("notes-open", show);
  store(OPEN_KEY, show ? "1" : "");
  if (show) renderNotes();
  host.onResize();
}

function chatName(book: string, p: Page) {
  if (!p.chat) return "";
  return host.chats(book).find((c) => c.id === p.chat)?.title ?? p.chatTitle ?? "chat";
}

function pageRow(book: string, p: Page) {
  const todos = p.blocks.filter((b) => b.type === "todo");
  const done = todos.filter((b) => b.done).length;
  const meta = todos.length ? `${done}/${todos.length}` : ago(p.updatedAt);
  const preview = p.blocks.find((b) => b.text.trim())?.text ?? "";
  const chat = chatName(book, p);
  const live = !!p.chat && p.chat === host.activeChatId();
  return `<button class="nt-page ${live ? "live" : ""}" data-book="${esc(book)}" data-page="${esc(p.id)}" title="${esc(preview.slice(0, 160))}">
    ${icon(todos.length ? "todo" : "file", 14)}<span>${esc(p.title || preview.slice(0, 60) || t("Sem título"))}</span>
    ${chat ? `<em class="nt-chip"><span class="nt-dot" style="--c:${esc(host.groups().find((g) => g.id === book)?.color ?? "var(--muted)")}"></span>${esc(chat)}</em>` : ""}
    <small class="${todos.length && done === todos.length ? "all-done" : ""}">${esc(meta)}</small>
  </button>`;
}

function section(id: string, name: string, color?: string) {
  const b = books.get(id);
  if (!b) void load(id);
  const isClosed = closed.has(id);
  const activeChat = host.activeChatId();
  const pages = b ? [...b.pages].sort((x, y) => Number(y.chat === activeChat && !!activeChat) - Number(x.chat === activeChat && !!activeChat) || y.updatedAt - x.updatedAt) : [];
  const body = !b
    ? `<p class="nt-empty">${icon("loader", 13, "spin")}</p>`
    : pages.length
      ? pages.map((p) => pageRow(id, p)).join("")
      : `<button class="nt-new" data-act="new" data-book="${esc(id)}">${icon("plus", 13)} ${t("Nova página")}</button>`;
  return `<section class="nt-sec">
    <div class="nt-sec-head" data-act="fold" data-book="${esc(id)}">
      <span class="fx-chev">${icon(isClosed ? "chevronRight" : "chevronDown", 12)}</span>
      ${color ? `<span class="proj-dot" style="background:${esc(color)}"></span>` : icon("notes", 13)}
      <b>${esc(name)}</b>${pages.length ? `<small>${pages.length}</small>` : ""}
      <button class="icon" data-act="new" data-book="${esc(id)}" title="${t("Nova página")}">${icon("plus", 14)}</button>
    </div>
    ${isClosed ? "" : `<div class="nt-pages">${body}</div>`}
  </section>`;
}

function blockRow(b: Block) {
  const todo = b.type === "todo";
  const placeholder = { text: t("Escreva, ou / para comandos"), todo: t("Tarefa"), heading: t("Título"), bullet: t("Item") }[b.type];
  return `<div class="nt-block ${b.type} ${b.done ? "done" : ""}" data-block="${esc(b.id)}">
    ${todo ? `<button class="nt-check" data-act="check" tabindex="-1" title="${t("Concluir (⌘↵)")}">${b.done ? icon("check", 12) : ""}</button>` : ""}
    ${b.type === "bullet" ? `<span class="nt-bullet"></span>` : ""}
    <textarea class="nt-line" rows="1" spellcheck="false" placeholder="${placeholder}">${esc(b.text)}</textarea>
    <button class="icon nt-swap" data-act="swap" tabindex="-1" title="${todo ? t("Virar texto") : t("Virar tarefa")}">${icon(todo ? "file" : "todo", 12)}</button>
  </div>`;
}

function normalizeKey(v: string) {
  return v.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase();
}

function showMenu(blockId: string, query: string) {
  const q = normalizeKey(query);
  const items = COMMANDS.filter((c) => !q || c.keys.some((k) => normalizeKey(k).startsWith(q)) || normalizeKey(c.label).includes(q));
  root.querySelector(".nt-menu")?.remove();
  if (!items.length) {
    menu = null;
    return;
  }
  const index = menu?.block === blockId ? Math.min(menu.index, items.length - 1) : 0;
  menu = { block: blockId, items, index };
  const row = root.querySelector<HTMLElement>(`[data-block="${CSS.escape(blockId)}"]`);
  if (!row) return;
  const el = document.createElement("div");
  el.className = "nt-menu";
  el.innerHTML = items
    .map(
      (c, i) => `<button class="${i === index ? "on" : ""}" data-cmd="${c.type}" tabindex="-1">${icon(c.ic, 14)}<span><b>${c.label}</b><small>${c.hint}</small></span></button>`,
    )
    .join("");
  row.appendChild(el);
}

function hideMenu() {
  menu = null;
  root.querySelector(".nt-menu")?.remove();
}

function applyCommand(type: Kind) {
  const p = current();
  const id = menu?.block;
  hideMenu();
  const b = p?.blocks.find((x) => x.id === id);
  if (!p || !b) return;
  b.text = b.text.replace(/^\/\S*/, "");
  setType(p, b, type, 0);
}

function chatSelect(p: Page) {
  if (!open || open.book === GENERAL) return "";
  const g = host.groups().find((x) => x.id === open!.book);
  const chats = host.chats(open.book);
  const gone = p.chat && !chats.some((c) => c.id === p.chat);
  const options = [
    { id: "", label: g?.name ?? t("Projeto"), hint: t("projeto todo") },
    ...chats.map((c) => ({ id: c.id, label: c.title, hint: "" })),
    ...(gone ? [{ id: p.chat!, label: p.chatTitle ?? "chat", hint: t("encerrado") }] : []),
  ];
  const now = options.find((o) => o.id === (p.chat ?? "")) ?? options[0];
  const dot = (main: boolean) => `<span class="nt-dot ${main ? "main" : ""}" style="--c:${esc(g?.color ?? "var(--muted)")}"></span>`;
  return `<div class="nt-assoc-wrap">
    <button class="nt-assoc ${assocOpen ? "on" : ""}" data-act="assoc" title="${t("Associar a um chat deste projeto")}">${dot(!p.chat)}<span>${esc(now.label)}</span>${icon("chevronDown", 12)}</button>
    ${
      assocOpen
        ? `<div class="nt-assoc-menu">${options
            .map(
              (o) => `<button data-assoc="${esc(o.id)}" class="${o.id === now.id ? "on" : ""}">${dot(!o.id)}<span>${esc(o.label)}</span>${o.hint ? `<small>${esc(o.hint)}</small>` : ""}${o.id === now.id ? icon("check", 12) : ""}</button>`,
            )
            .join("")}</div>`
        : ""
    }
  </div>`;
}

function pageView(p: Page) {
  const todos = p.blocks.filter((b) => b.type === "todo");
  const done = todos.filter((b) => b.done).length;
  return `<div class="nt-ed">
    <div class="nt-ed-head">
      <button class="icon" data-act="back" title="${t("Voltar (Esc)")}">${icon("arrowLeft", 14)}</button>
      ${chatSelect(p)}
      <span class="spacer"></span>
      ${todos.length ? `<span class="nt-count">${done}/${todos.length}</span>` : ""}
      <button class="icon" data-act="del-page" title="${t("Apagar página")}">${icon("trash", 13)}</button>
    </div>
    <input class="nt-title" value="${esc(p.title)}" placeholder="${t("Sem título")}" spellcheck="false" />
    <div class="nt-blocks">${p.blocks.map(blockRow).join("")}</div>
    <div class="nt-ed-add">
      <button data-act="add-text">${icon("plus", 12)} ${t("Texto")}</button>
      <button data-act="add-todo">${icon("todo", 12)} ${t("Tarefa")}</button>
    </div>
  </div>`;
}

function grow(t: HTMLTextAreaElement) {
  t.style.height = "auto";
  t.style.height = `${t.scrollHeight}px`;
}

function focusBlock(id: string, at: "start" | "end" | number = "end") {
  const t = root.querySelector<HTMLTextAreaElement>(`[data-block="${CSS.escape(id)}"] .nt-line`);
  if (!t) return;
  t.focus();
  const pos = at === "start" ? 0 : at === "end" ? t.value.length : at;
  t.setSelectionRange(pos, pos);
}

function paintPage(p: Page, focus?: { id: string; at?: "start" | "end" | number }) {
  menu = null;
  const wrap = root.querySelector<HTMLElement>(".nt-wrap")!;
  const scroll = wrap.querySelector(".nt-body")?.scrollTop ?? 0;
  wrap.dataset.showing = p.id;
  wrap.innerHTML = `<div class="nt-body editing">${pageView(p)}</div>`;
  wrap.querySelector(".nt-body")!.scrollTop = scroll;
  wrap.querySelectorAll<HTMLTextAreaElement>(".nt-line").forEach(grow);
  if (focus) focusBlock(focus.id, focus.at);
}

export function renderNotes() {
  if (!root || root.hidden) return;
  const wrap = root.querySelector<HTMLElement>(".nt-wrap")!;
  const p = current();
  if (open && !p) open = null;
  if (p) {
    if (wrap.dataset.showing !== p.id) paintPage(p);
    return;
  }
  delete wrap.dataset.showing;
  const scroll = wrap.querySelector(".nt-body")?.scrollTop ?? 0;
  const active = host.activeGroupId();
  const groups = [...host.groups()].sort((a, b) => (a.id === active ? -1 : b.id === active ? 1 : 0));
  wrap.innerHTML = `<div class="nt-body">${section(GENERAL, t("Gerais"))}${groups.map((g) => section(g.id, g.name, g.color)).join("")}</div>`;
  wrap.querySelector(".nt-body")!.scrollTop = scroll;
}

function newPage(book: string) {
  const b = books.get(book);
  if (!b) return;
  const chat = book !== GENERAL && book === host.activeGroupId() ? host.activeChatId() : undefined;
  const p: Page = { id: uid(), title: "", blocks: [block("text")], updatedAt: Date.now() };
  if (chat) Object.assign(p, { chat, chatTitle: host.chats(book).find((c) => c.id === chat)?.title });
  b.pages.push(p);
  open = { book, id: p.id };
  save(book);
  renderNotes();
  root.querySelector<HTMLInputElement>(".nt-title")?.focus();
}

function back() {
  assocOpen = false;
  const p = current();
  if (open && p && isEmpty(p)) {
    const b = books.get(open.book)!;
    b.pages = b.pages.filter((x) => x !== p);
    save(open.book);
  }
  open = null;
  renderNotes();
}

function insertAfter(p: Page, afterId: string | null, nb: Block) {
  const at = afterId ? p.blocks.findIndex((b) => b.id === afterId) + 1 : p.blocks.length;
  p.blocks.splice(at, 0, nb);
  touch(p);
  paintPage(p, { id: nb.id, at: "start" });
}

function setType(p: Page, b: Block, type: Kind, caret: number) {
  b.type = type;
  if (type === "todo") b.done = false;
  else delete b.done;
  touch(p);
  paintPage(p, { id: b.id, at: caret });
}

function onKey(e: KeyboardEvent) {
  const t = e.target as HTMLElement;
  if (menu) {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const n = menu.items.length;
      menu.index = (menu.index + (e.key === "ArrowDown" ? 1 : n - 1)) % n;
      root.querySelectorAll(".nt-menu button").forEach((x, i) => x.classList.toggle("on", i === menu!.index));
      return;
    }
    if (e.key === "Enter" || e.key === "Tab") {
      e.preventDefault();
      return applyCommand(menu.items[menu.index].type);
    }
    if (e.key === "Escape") {
      e.preventDefault();
      return hideMenu();
    }
  }
  if (e.key === "Escape" && open) {
    e.preventDefault();
    return back();
  }
  const p = current();
  if (!p) return;
  if (t.classList.contains("nt-title") && (e.key === "Enter" || e.key === "ArrowDown")) {
    e.preventDefault();
    return focusBlock(p.blocks[0].id, "start");
  }
  if (!t.classList.contains("nt-line")) return;
  const area = t as HTMLTextAreaElement;
  const id = area.closest<HTMLElement>("[data-block]")!.dataset.block!;
  const i = p.blocks.findIndex((b) => b.id === id);
  const b = p.blocks[i];
  const atStart = area.selectionStart === 0 && area.selectionEnd === 0;
  const atEnd = area.selectionStart === area.value.length;
  if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && b.type === "todo") {
    e.preventDefault();
    b.done = !b.done;
    touch(p);
    return paintPage(p, { id, at: area.selectionStart });
  }
  if (e.key === "Enter" && !e.shiftKey) {
    e.preventDefault();
    if ((b.type === "todo" || b.type === "bullet") && !b.text.trim()) return setType(p, b, "text", 0);
    const tail = area.value.slice(area.selectionEnd);
    b.text = area.value.slice(0, area.selectionStart);
    return insertAfter(p, id, block(b.type === "heading" ? "text" : b.type, tail));
  }
  if (e.key === "Backspace" && atStart) {
    if (b.type !== "text") {
      e.preventDefault();
      return setType(p, b, "text", 0);
    }
    if (i > 0) {
      e.preventDefault();
      const prev = p.blocks[i - 1];
      const join = prev.text.length;
      prev.text += b.text;
      p.blocks.splice(i, 1);
      touch(p);
      return paintPage(p, { id: prev.id, at: join });
    }
  }
  if (e.key === "ArrowUp" && atStart) {
    e.preventDefault();
    if (i > 0) focusBlock(p.blocks[i - 1].id, "end");
    else root.querySelector<HTMLInputElement>(".nt-title")?.focus();
  }
  if (e.key === "ArrowDown" && atEnd && i < p.blocks.length - 1) {
    e.preventDefault();
    focusBlock(p.blocks[i + 1].id, "start");
  }
}

function onInput(e: Event) {
  const t = e.target as HTMLInputElement | HTMLTextAreaElement;
  const p = current();
  if (!p) return;
  if (t.classList.contains("nt-title")) {
    p.title = t.value;
    return touch(p);
  }
  if (!t.classList.contains("nt-line")) return;
  const id = t.closest<HTMLElement>("[data-block]")!.dataset.block!;
  const b = p.blocks.find((x) => x.id === id)!;
  if (b.type === "text") {
    for (const [re, kind] of SHORTCUTS) {
      const m = re.exec(t.value);
      if (m) {
        hideMenu();
        b.text = t.value.slice(m[0].length);
        return setType(p, b, kind, 0);
      }
    }
  }
  b.text = t.value;
  const slash = /^\/(\S*)$/.exec(t.value);
  if (slash) showMenu(id, slash[1]);
  else if (menu) hideMenu();
  grow(t as HTMLTextAreaElement);
  touch(p);
}

async function onClick(e: MouseEvent) {
  const el = e.target as HTMLElement;
  const assoc = el.closest<HTMLElement>("[data-assoc]");
  if (assoc && open) {
    const p = current();
    if (p) {
      const id = assoc.dataset.assoc!;
      if (id) {
        p.chat = id;
        p.chatTitle = host.chats(open.book).find((c) => c.id === id)?.title ?? p.chatTitle;
      } else {
        delete p.chat;
        delete p.chatTitle;
      }
      touch(p);
      assocOpen = false;
      paintPage(p);
    }
    return;
  }
  if (el.closest<HTMLElement>("[data-act]")?.dataset.act === "assoc") {
    assocOpen = !assocOpen;
    const p = current();
    if (p) paintPage(p);
    return;
  }
  if (assocOpen) {
    assocOpen = false;
    const p = current();
    if (p) paintPage(p);
  }
  const cmd = el.closest<HTMLElement>("[data-cmd]")?.dataset.cmd as Kind | undefined;
  if (cmd) return applyCommand(cmd);
  if (menu && !el.closest(".nt-menu")) hideMenu();
  const actEl = el.closest<HTMLElement>("[data-act]");
  const act = actEl?.dataset.act;
  const book = actEl?.dataset.book;
  if (act === "close") return toggleNotes(false);
  if (act === "new" && book) {
    e.stopPropagation();
    closed.delete(book);
    return newPage(book);
  }
  if (act === "fold" && book) {
    if (closed.has(book)) closed.delete(book);
    else closed.add(book);
    store(CLOSED_KEY, JSON.stringify([...closed]));
    return renderNotes();
  }
  const pageEl = el.closest<HTMLElement>(".nt-page[data-page]");
  if (pageEl) {
    open = { book: pageEl.dataset.book!, id: pageEl.dataset.page! };
    return renderNotes();
  }
  const p = current();
  if (!p || !open) return;
  if (act === "back") return back();
  if (act === "del-page") {
    if (!isEmpty(p) && !(await host.confirm(t("Apagar <b>{title}</b>?", { title: esc(p.title || t("esta página")) })))) return;
    const b = books.get(open.book)!;
    b.pages = b.pages.filter((x) => x !== p);
    save(open.book);
    open = null;
    return renderNotes();
  }
  if (act === "add-text" || act === "add-todo") {
    const last = p.blocks[p.blocks.length - 1];
    const type = act === "add-todo" ? "todo" : "text";
    if (last && !last.text.trim() && last.type !== type) return setType(p, last, type, 0);
    if (last && !last.text.trim()) return focusBlock(last.id);
    return insertAfter(p, null, block(type));
  }
  const b = p.blocks.find((x) => x.id === el.closest<HTMLElement>("[data-block]")?.dataset.block);
  if (!b) {
    if (el.closest(".nt-blocks") === el) focusBlock(p.blocks[p.blocks.length - 1].id);
    return;
  }
  if (act === "check") {
    b.done = !b.done;
    touch(p);
    return paintPage(p);
  }
  if (act === "swap") return setType(p, b, b.type === "todo" ? "text" : "todo", b.text.length);
}

export function initNotes(h: NotesHost) {
  host = h;
  root = document.querySelector("#notes") as HTMLElement;
  root.innerHTML = `<header class="fx-head"></header><div class="nt-wrap"></div><div class="files-resize"></div>`;
  const relabel = () => {
    root.querySelector(".fx-head")!.innerHTML = `<span>${t("Notas")}</span>
      <button class="icon" data-act="close" title="${t("Fechar")}">${icon("x", 14)}</button>`;
    root.querySelector(".files-resize")!.setAttribute("title", t("Arraste para ajustar · duplo clique para o tamanho padrão"));
    delete root.querySelector<HTMLElement>(".nt-wrap")!.dataset.showing;
    renderNotes();
  };
  relabel();
  onLangChange(relabel);
  root.addEventListener("click", (e) => void onClick(e));
  root.addEventListener("keydown", onKey);
  root.addEventListener("input", onInput);
  bindPanelResize(root.querySelector(".files-resize") as HTMLElement, () => host.onResize());
  if (read(OPEN_KEY) && document.querySelector<HTMLElement>("#files")?.hidden !== false) toggleNotes(true);
}
