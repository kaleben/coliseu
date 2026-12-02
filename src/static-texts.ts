import { t } from "./i18n";

const setTitle = (sel: string, text: string) => {
  const el = document.querySelector<HTMLElement>(sel);
  if (el) el.title = text;
};

export function applyStaticTexts() {
  setTitle("#open-settings", t("Configurações"));
  setTitle("#nav-files", t("Arquivos (Ctrl+Shift+B)"));
  setTitle("#nav-run", t("Janelas do projeto (Ctrl+Shift+L)"));
  setTitle("#nav-docker", t("Containers do Docker (Ctrl+Shift+K)"));
  setTitle("#add-group", t("Novo grupo"));
  const groups = document.querySelector<HTMLElement>(".side-label > span");
  if (groups) groups.textContent = t("Grupos");
}
