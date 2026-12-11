import { disabledForForm, inputTypeOf, numberBadInput, parseDateValue, temporalTypeOf, temporalValidationSpec } from "./form-fields.ts";
import type { Props } from "./props.ts";
import { subtree } from "./wire-props.ts";

interface FormNode<Node> {
  tag?: string;
  _value?: unknown;
  parent?: Node | null;
  kids?: readonly Node[];
  props?: Props;
  isConnected?: boolean;
  value?: unknown;
  checked?: boolean;
  willValidate?: boolean;
  customValidationMessage?: string;
  getAttribute(name: string): string | null;
  hasAttribute(name: string): boolean;
  focus(): void;
  setCustomValidity?(message: unknown): void;
  checkValidity?(): boolean;
  reportValidity?(): boolean;
  requestSubmit?(): void;
  reset?(): void;
}

interface Hooks<Node> {
  instances: { values(): IterableIterator<Node> };
  fireInvalid(control: Node): void;
  dispatchSubmit(form: Node): void;
  dispatchReset(form: Node): { defaultPrevented: boolean };
  resetFormControls(form: Node): void;
}

export const controlType = (node: { tag?: string; props?: Props; getAttribute?(name: string): string | null }) =>
  node.tag === "input" ? inputTypeOf(node) : node.tag;

function rootOf<Node extends FormNode<Node>>(node: Node): Node {
  while (node.parent) node = node.parent;
  return node;
}

export function createForms<Node extends FormNode<Node>>({
  instances, fireInvalid, dispatchSubmit, dispatchReset, resetFormControls,
}: Hooks<Node>) {
  const ownerForm = (source: Node) => {
    const id = source.getAttribute("form");
    if (id !== null && source.isConnected) {
      if (!id) return null;
      const owner = subtree(rootOf(source)).find((node) => node.getAttribute("id") === id);
      return owner?.tag === "form" ? owner : null;
    }
    for (let n = source.parent; n; n = n.parent) if (n.tag === "form") return n;
    return null;
  };
  // Constraint validation: what form libraries (react-hook-form, formik) read before they take
  // over submission. Validatable controls are inputs/selects/textareas; buttons only submit.
  const VALIDATABLE = new Set(["input", "select", "textarea"]);
  const LISTED = new Set(["input", "select", "textarea", "button"]);
  // Types barred from constraint validation in a browser.
  const NONVALIDATING = new Set(["hidden", "submit", "button", "reset"]);
  const propOrAttr = (inst: FormNode<Node>, prop: string, attr = prop.toLowerCase()) => inst.props?.[prop] ?? (inst.hasAttribute(attr) ? inst.getAttribute(attr) : undefined);
  const controlValid = (inst: Node) => {
    const flags = {
      valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false,
      rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false,
      customError: Boolean(inst.customValidationMessage), valid: true,
    };
    const type = controlType(inst);
    const value = String(inst.value ?? "");
    const empty = value === "";
    const checkbox = type === "checkbox" || type === "radio";
    const required = propOrAttr(inst, "required") != null && propOrAttr(inst, "required") !== false;
    if (required && checkbox && type === "checkbox" && !inst.checked) flags.valueMissing = true;
    if (type === "radio") {
      // A radio group is valid when any of its members is checked, and required when any is.
      // Nameless radios belong to no group: each stands alone, as in a browser.
      const name = propOrAttr(inst, "name");
      const form = ownerForm(inst);
      const group = name == null
        ? [inst]
        : [...instances.values()].filter(
            (n) => n.tag === "input" && controlType(n) === "radio" && propOrAttr(n, "name") === name && ownerForm(n) === form,
          );
      const groupRequired = group.some((n) => propOrAttr(n, "required") != null && propOrAttr(n, "required") !== false);
      if (groupRequired && !group.some((n) => n.checked)) flags.valueMissing = true;
    }
    if (required && !checkbox && empty) flags.valueMissing = true;
    if (type === "number" && numberBadInput(inst._value ?? value)) flags.badInput = true;
    if (!empty) {
      if (type === "email" && !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(value)) flags.typeMismatch = true;
      if (type === "url") {
        try {
          new URL(value);
        } catch {
          flags.typeMismatch = true;
        }
      }
      const pattern = propOrAttr(inst, "pattern");
      if (inst.tag === "input" && pattern != null) {
        try {
          if (!new RegExp(`^(?:${pattern})$`, "u").test(value)) flags.patternMismatch = true;
        } catch {}
      }
      const minLength = Number(propOrAttr(inst, "minLength") ?? propOrAttr(inst, "minlength"));
      if (Number.isFinite(minLength) && propOrAttr(inst, "minLength") != null && value.length < minLength) flags.tooShort = true;
      const maxLength = Number(propOrAttr(inst, "maxLength") ?? propOrAttr(inst, "maxlength"));
      if (Number.isFinite(maxLength) && maxLength >= 0 && propOrAttr(inst, "maxLength") != null && value.length > maxLength) flags.tooLong = true;
      const temporalType = temporalTypeOf(inst);
      if (temporalType) {
        const spec = temporalValidationSpec(inst, temporalType);
        const num = spec.parse(value) ?? NaN;
        if (Number.isNaN(num)) flags.badInput = true;
        else {
          if (propOrAttr(inst, "min") != null && spec.min != null && num < spec.min) flags.rangeUnderflow = true;
          if (propOrAttr(inst, "max") != null && spec.max != null && num > spec.max) flags.rangeOverflow = true;
          if (!spec.any) {
            const quotient = (num - spec.base) / spec.step;
            if (Math.abs(quotient - Math.round(quotient)) > 1e-8) flags.stepMismatch = true;
          }
        }
      }
      if (type === "number" || type === "range" || type === "date") {
        const date = type === "date";
        const dayMs = 86_400_000;
        const num = date ? (parseDateValue(value) ?? NaN) / dayMs : Number(value);
        if (Number.isNaN(num)) flags.badInput = true;
        else {
          const parseLimit = (raw: unknown) => date ? (parseDateValue(raw) ?? NaN) / dayMs : Number(raw);
          const min = parseLimit(propOrAttr(inst, "min"));
          const max = parseLimit(propOrAttr(inst, "max"));
          if (propOrAttr(inst, "min") != null && Number.isFinite(min) && num < min) flags.rangeUnderflow = true;
          if (propOrAttr(inst, "max") != null && Number.isFinite(max) && num > max) flags.rangeOverflow = true;
          const stepRaw = propOrAttr(inst, "step");
          const stepNumber = Number(stepRaw);
          const step = String(stepRaw ?? "").trim().toLowerCase() === "any" ? null : Number.isFinite(stepNumber) && stepNumber > 0 ? stepNumber : 1;
          if (step != null) {
            // The step lattice starts at min when one parses and otherwise at zero (the useful
            // part of the HTML step base for number-like fields). A missing or invalid step is 1.
            const base = propOrAttr(inst, "min") != null && Number.isFinite(min) ? min : 0;
            const quotient = (num - base) / step;
            if (Math.abs(quotient - Math.round(quotient)) > 1e-8) flags.stepMismatch = true;
          }
        }
      }
    }
    flags.valid = !Object.entries(flags).some(([k, v]) => k !== "valid" && v);
    return flags;
  };
  const validationMessageFor = (inst: Node) => {
    if (!inst.willValidate) return "";
    if (inst.customValidationMessage) return inst.customValidationMessage;
    const v = controlValid(inst);
    const type = controlType(inst);
    if (v.valueMissing) return type === "checkbox" || type === "radio" ? "Please check this box if you want to proceed." : inst.tag === "select" ? "Please select an item in the list." : "Please fill out this field.";
    if (v.typeMismatch) return type === "email" ? "Please enter an email address." : "Please enter a URL.";
    if (v.patternMismatch) return "Please match the requested format.";
    if (v.tooLong) return "Please shorten this text.";
    if (v.tooShort) return "Please lengthen this text.";
    if (v.rangeUnderflow) return `Value must be greater than or equal to ${propOrAttr(inst, "min")}.`;
    if (v.rangeOverflow) return `Value must be less than or equal to ${propOrAttr(inst, "max")}.`;
    if (v.stepMismatch) {
      const num = Number(inst.value ?? "");
      const stepRaw = propOrAttr(inst, "step");
      const parsedStep = Number(stepRaw);
      const step = stepRaw == null || !Number.isFinite(parsedStep) || parsedStep <= 0 ? 1 : parsedStep;
      const parsedMin = Number(propOrAttr(inst, "min"));
      const base = propOrAttr(inst, "min") != null && Number.isFinite(parsedMin) ? parsedMin : 0;
      const lower = base + Math.floor((num - base) / step) * step;
      const upper = lower + step;
      const minAligned = Number.isFinite(parsedMin) ? base + Math.ceil((parsedMin - base) / step) * step : -Infinity;
      const maxRaw = Number(propOrAttr(inst, "max"));
      const maxAligned = propOrAttr(inst, "max") != null && Number.isFinite(maxRaw) ? base + Math.floor((maxRaw - base) / step) * step : Infinity;
      const lowValid = lower >= minAligned - 1e-9 && lower <= maxAligned + 1e-9;
      const highValid = upper >= minAligned - 1e-9 && upper <= maxAligned + 1e-9;
      const format = (v: number) => String(Math.round(v * 1e10) / 1e10);
      if (lowValid && highValid && Math.abs(upper - lower) > 1e-9) {
        return `Please enter a valid value. The two nearest valid values are ${format(lower)} and ${format(upper)}.`;
      }
      if (lowValid) return `Please enter a valid value. The nearest valid value is ${format(lower)}.`;
      if (highValid) return `Please enter a valid value. The nearest valid value is ${format(upper)}.`;
    }
    if (v.badInput) return "Please enter a number.";
    return "";
  };
  // A form's controls are its descendants plus anywhere-in-the-document controls whose `form`
  // attribute names it, as in the DOM's `form.elements`.
  const formControls = (form: Node) => {
    const id = form.getAttribute("id");
    const document = form.isConnected && id ? subtree(rootOf(form)) : undefined;
    const isNamedOwner = document?.find((node) => node.getAttribute("id") === id) === form;
    const scope = isNamedOwner ? document! : subtree(form);
    return scope.filter((node) => {
      if (!LISTED.has(node.tag ?? "")) return false;
      const association = node.getAttribute("form");
      if (association !== null && node.isConnected) return isNamedOwner && association === id;
      return ownerForm(node) === form;
    });
  };
  const validatable = (inst: Node) => {
    if (!VALIDATABLE.has(inst.tag ?? "") || NONVALIDATING.has(controlType(inst) ?? "")) return false;
    return !disabledForForm(inst);
  };
  // The DOM properties and methods of a form control, defined per instance because controls
  // reach the tree through both React and library-built DOM.
  const addControlApi = (inst: Node) => {
    Object.defineProperty(inst, "form", { get: () => ownerForm(inst), enumerable: true, configurable: true });
    if (!VALIDATABLE.has(inst.tag ?? "")) return;
    Object.defineProperties(inst, {
      willValidate: { get: () => validatable(inst), enumerable: true },
      validity: { get: () => controlValid(inst), enumerable: true },
      validationMessage: { get: () => validationMessageFor(inst), enumerable: true },
    });
    inst.setCustomValidity = (message: unknown) => {
      inst.customValidationMessage = String(message ?? "");
    };
    inst.checkValidity = () => {
      if (!validatable(inst) || controlValid(inst).valid) return true;
      fireInvalid(inst);
      return false;
    };
    // No native validation UI to show: reporting is checking, with focus on the control.
    inst.reportValidity = () => {
      const ok = inst.checkValidity!();
      if (!ok) inst.focus();
      return ok;
    };
  };
  const addFormApi = (inst: Node) => {
    // `form.elements`: a live list of the form's controls, indexable by position or name.
    Object.defineProperty(inst, "elements", {
      get: () => {
        const list = formControls(inst);
        const namedItem = (name: string) => list.find((c) => c.props?.name === name || c.getAttribute("name") === name || c.props?.id === name || c.getAttribute("id") === name) ?? null;
        return new Proxy(list, {
          get: (target, key) => {
            if (key === "namedItem") return namedItem;
            if (Reflect.has(target, key)) return Reflect.get(target, key);
            return typeof key === "string" ? (namedItem(key) ?? undefined) : undefined;
          },
        });
      },
      enumerable: true,
    });
    inst.checkValidity = () => {
      let ok = true;
      for (const c of formControls(inst)) if (validatable(c) && !controlValid(c).valid) {
        fireInvalid(c);
        ok = false;
      }
      return ok;
    };
    inst.reportValidity = () => {
      let first: Node | null = null;
      for (const c of formControls(inst)) if (validatable(c) && !controlValid(c).valid) {
        fireInvalid(c);
        first ??= c;
      }
      first?.focus();
      return !first;
    };
    // `form.requestSubmit()`: validate like a submit button would, then dispatch `submit`.
    inst.requestSubmit = () => {
      if (!validateForm(inst)) return;
      dispatchSubmit(inst);
    };
    // `form.reset()`: dispatch `reset` (cancelable), then restore every control's default
    // value, as a reset button's click does.
    inst.reset = () => {
      if (!dispatchReset(inst).defaultPrevented) resetFormControls(inst);
    };
  };
  // Every invalid control hears `invalid` and the first takes focus; submission stops there.
  const validateForm = (form: Node) => {
    let first: Node | null = null;
    for (const c of formControls(form)) {
      if (!validatable(c) || controlValid(c).valid) continue;
      fireInvalid(c);
      first ??= c;
    }
    first?.focus();
    return !first;
  };
  return { ownerForm, addControlApi, addFormApi, formControls, validateForm };
}
