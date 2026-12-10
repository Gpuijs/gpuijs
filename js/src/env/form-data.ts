import { disabledForForm } from "../dom/forms.ts";
import type { HostElement } from "../dom/host-node.ts";

type FormControl = HTMLInputElement | HTMLButtonElement | HTMLSelectElement | HTMLTextAreaElement;

export class FormDataEvent extends Event {
  readonly formData: FormData;

  constructor(type: string, init: FormDataEventInit) {
    super(type, init);
    this.formData = init.formData;
  }
}

function controlType(control: FormControl) {
  const type = control.getAttribute("type")?.toLowerCase() ?? "";
  return control.localName === "button" && type !== "reset" && type !== "button" ? "submit" : type;
}

function appendSelect(data: FormData, select: HTMLSelectElement, name: string) {
  const options = Array.from(select.querySelectorAll("option"));
  const selected = options.filter((option) => option.selected ?? option.hasAttribute("selected"));
  const enabled = (option: HTMLOptionElement) => !option.hasAttribute("disabled") && !option.closest("optgroup[disabled]");
  if (select.multiple || select.hasAttribute("multiple")) {
    for (const option of selected) if (enabled(option)) data.append(name, option.value);
    return;
  }
  const host = select as unknown as HostElement;
  const selectedOption = host._value == null ? selected.at(-1) ?? options.find(enabled)
    : options.find((option) => option.value === select.value);
  if (selectedOption && enabled(selectedOption)) data.append(name, selectedOption.value);
}

/** Serializes the successful form controls in document order and emits the formdata event. */
export function formDataConstructor(Native: typeof globalThis.FormData) {
  return class GPUiJSFormData extends Native {
    constructor(form?: HTMLFormElement, submitter?: HTMLElement | null) {
      super();
      if (form === undefined) return;
      if (!(form instanceof HTMLFormElement)) throw new TypeError("Expected an HTMLFormElement");
      if (submitter != null) {
        const control = submitter as FormControl;
        const type = controlType(control);
        const submits = (control.localName === "input" && (type === "submit" || type === "image"))
          || (control.localName === "button" && type === "submit");
        if (!submits) throw new TypeError("The submitter must be a submit button");
        if (control.form !== form) throw new DOMException("The submitter does not belong to the form", "NotFoundError");
      }
      for (const element of Array.from(form.elements)) {
        const control = element as FormControl;
        const type = controlType(control);
        if (disabledForForm(control as unknown as HostElement) || control.closest("datalist")) continue;
        const name = control.getAttribute("name") ?? "";
        if (control.localName === "input" && type === "image") {
          if (control === submitter) {
            const prefix = name ? name + "." : "";
            this.append(prefix + "x", "0");
            this.append(prefix + "y", "0");
          }
          continue;
        }
        if (!name || type === "button" || type === "reset" || (type === "submit" && control !== submitter)) continue;
        if ((type === "checkbox" || type === "radio") && !(control as HTMLInputElement).checked) continue;
        if (control.localName === "select") {
          appendSelect(this, control as HTMLSelectElement, name);
        } else if (control.localName === "input" && type === "file") {
          const files = (control as HTMLInputElement).files;
          if (files?.length) for (const file of Array.from(files)) this.append(name, file);
          else this.append(name, new File([], "", { type: "application/octet-stream" }));
        } else {
          this.append(name, control.value ?? "");
        }
      }
      form.dispatchEvent(new FormDataEvent("formdata", { formData: this, bubbles: true }));
    }
  };
}
