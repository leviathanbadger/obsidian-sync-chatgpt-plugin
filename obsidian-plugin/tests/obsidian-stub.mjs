const { el, buttons } = globalThis.fixture;
export class Modal {
  contentEl = el;
  modalEl = el;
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
        buttons.set(this.label, fn);
      },
    });
    return this;
  }
}
