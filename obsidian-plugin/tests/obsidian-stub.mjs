export class Plugin {}
export class PluginSettingTab {}
export class MarkdownView {}
export const editorInfoField = {};
export const editorLivePreviewField = {};
export function setIcon() {}
export function setTooltip() {}
export class Modal {
  contentEl = globalThis.fixture.el;
  modalEl = globalThis.fixture.el;
  setTitle() {}
  open() {
    this.onOpen();
  }
  close() {
    this.onClose();
  }
}
export class Notice {}
export class Setting {
  setName() {
    return this;
  }
  addButton(callback) {
    callback({
      setButtonText(text) {
        this.label = text;
        return this;
      },
      setWarning() {
        return this;
      },
      setCta() {
        return this;
      },
      setDisabled() {},
      onClick(fn) {
        globalThis.fixture.buttons.set(this.label, fn);
      },
    });
    return this;
  }
}
