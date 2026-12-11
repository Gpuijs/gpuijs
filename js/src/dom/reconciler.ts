import { createContext } from "react";
import Reconciler from "react-reconciler";
import { DefaultEventPriority } from "react-reconciler/constants.js";
import type { CommitOp, WireProps } from "../protocol/messages.ts";
import type { HostElement } from "./host-node.ts";
import { controlWriteValue } from "./form-fields.ts";
import { canonicalProps, sameProps, type Props } from "./props.ts";

type HostContainer = HostElement;

interface ElementFields {
  hid: number;
  tag: string;
  props: Props;
  fiber: Reconciler.Fiber;
  parent: HostContainer | null;
  seq: number;
  _value: unknown;
}

type ReconciledElement = HostElement & ElementFields;
type HostText = HostElement & { hid: number; text: string; tag?: undefined };
type HostInstance = ReconciledElement | HostText;

interface Hooks {
  allocateId(): number;
  createElement(fields: ElementFields): ReconciledElement;
  register(instance: HostInstance): void;
  unregister(instance: HostInstance): void;
  append(parent: HostContainer, child: HostInstance): void;
  insert(parent: HostContainer, child: HostInstance, before: HostInstance): void;
  remove(parent: HostContainer, child: HostInstance): void;
  wire(instance: HostElement): WireProps;
  emitProps(instance: HostElement): void;
  syncStyle(instance: HostElement): void;
  createText(text: string): HostText;
  setText(instance: HostText, text: string): void;
  release(instance: HostInstance): void;
  queue(op: CommitOp): void;
  flush(): void;
  getPriority(): Reconciler.EventPriority;
  setPriority(priority: Reconciler.EventPriority): void;
}

type Config = Reconciler.HostConfig<
  string, Props, HostContainer, ReconciledElement, HostText,
  never, never, never, ReconciledElement, HostInstance,
  object, never, ReturnType<typeof setTimeout>, -1,
  null, void, never, never, never, never
>;

const INPUTS = new Set(["input", "textarea", "select"]);

export function createHostReconciler({
  allocateId, createElement, register, unregister, append, insert, remove, wire,
  emitProps, syncStyle, createText, setText, release, queue, flush, getPriority, setPriority,
}: Hooks) {
  const config: Config = {
    rendererPackageName: "gpuijs",
    rendererVersion: "0.1.0",
    extraDevToolsConfig: null,
    bindToConsole(method, args) {
      return () => {
        const log: unknown = Reflect.get(console, method);
        if (typeof log === "function") log.apply(console, args);
      };
    },
    supportsMutation: true,
    supportsPersistence: false,
    supportsHydration: false,
    isPrimaryRenderer: true,
    supportsMicrotasks: true,
    scheduleMicrotask: queueMicrotask,
    scheduleTimeout: setTimeout,
    cancelTimeout: clearTimeout,
    noTimeout: -1,
    getRootHostContext: () => ({}),
    getChildHostContext: (ctx) => ctx,
    getPublicInstance: (inst) => inst,
    prepareForCommit: () => null,
    resetAfterCommit: flush,
    preparePortalMount() {},

    createInstance(type, props, _root, _context, fiber) {
      const canonical = canonicalProps(props);
      const initial = props.value ?? props.defaultValue;
      const control = { tag: type, props: canonical };
      const inst = createElement({ hid: allocateId(), tag: type, props: canonical, fiber, parent: null, seq: 0, _value: initial == null ? initial : controlWriteValue(control, initial) });
      register(inst);
      inst.wired = wire(inst);
      queue({ el: [inst.hid, type, inst.wired] });
      syncStyle(inst);
      return inst;
    },
    createTextInstance: createText,
    appendInitialChild: append,
    appendChild: append,
    appendChildToContainer: append,
    insertBefore: insert,
    insertInContainerBefore: insert,
    removeChild: remove,
    removeChildFromContainer: remove,
    finalizeInitialChildren: () => false,
    shouldSetTextContent: () => false,
    commitUpdate(inst, type, oldProps, newProps) {
      // A new value from React replaces one a script wrote, and is what the control now shows.
      if (oldProps.value !== newProps.value) {
        inst.written = undefined;
        if (newProps.value != null) inst._value = controlWriteValue({ tag: inst.tag, props: canonicalProps(newProps) }, newProps.value);
      }
      // So does one for an attribute a script wrote; the others keep the script's value.
      if (inst.attrWrites) {
        const kept: Props = {};
        const seen = canonicalProps(oldProps);
        const incoming = canonicalProps(newProps);
        for (const k of inst.attrWrites) {
          if (seen[k] === incoming[k]) kept[k] = inst.props[k];
          else inst.attrWrites.delete(k);
        }
        newProps = { ...newProps, ...kept };
      }
      const previous = inst.props;
      inst.props = canonicalProps(newProps);
      if (type === "canvas") {
        for (const dim of ["width", "height"] as const) {
          if (previous[dim] !== inst.props[dim]) inst.resetBitmap?.(dim);
        }
      }
      // A controlled input clicked through `toggle` shows its optimistic `_checked` until
      // this commit: the committed prop replaces it, whether React accepted it or not.
      if (inst._restoreChecked && inst.props.checked != null) {
        delete inst._checked;
        delete inst._restoreChecked;
      }
      // React calls this for every element of a re-rendered component, mostly with equal props.
      // Inputs always re-emit: their props carry the change `seq` JS has seen.
      if (!INPUTS.has(type) && sameProps(oldProps, newProps)) return syncStyle(inst);
      emitProps(inst);
      syncStyle(inst);
    },
    commitTextUpdate(inst, _old, text) {
      setText(inst, text);
    },
    resetTextContent() {},
    clearContainer() {},
    hideInstance(inst) {
      inst.suspended = true;
      emitProps(inst);
    },
    unhideInstance(inst) {
      inst.suspended = false;
      emitProps(inst);
    },
    hideTextInstance(inst) {
      queue({ settext: [inst.hid, ""] });
    },
    unhideTextInstance(inst, text) {
      queue({ settext: [inst.hid, text] });
    },
    detachDeletedInstance(inst) {
      release(inst);
      unregister(inst);
    },
    getInstanceFromNode: () => null,
    beforeActiveInstanceBlur() {},
    afterActiveInstanceBlur() {},
    prepareScopeUpdate() {},
    getInstanceFromScope: () => null,
    setCurrentUpdatePriority(p) {
      setPriority(p);
    },
    getCurrentUpdatePriority: getPriority,
    resolveUpdatePriority: () => getPriority() || DefaultEventPriority,
    maySuspendCommit: () => false,
    maySuspendCommitOnUpdate: () => false,
    maySuspendCommitInSyncRender: () => false,
    preloadInstance: () => true,
    startSuspendingCommit() {},
    getSuspendedCommitReason: () => null,
    suspendInstance() {},
    // Called on every transition commit (react-router navigations); there are no view transitions.
    suspendOnActiveViewTransition() {},
    waitForCommitToBeReady: () => null,
    NotPendingTransition: null,
    HostTransitionContext: createContext(null),
    resetFormInstance() {},
    requestPostPaintCallback() {},
    shouldAttemptEagerTransition: () => false,
    trackSchedulerEvent() {},
    resolveEventType: () => null,
    resolveEventTimeStamp: () => -1.1,
  };
  return Reconciler(config);
}
