// The commands of the redaction (whole objects, or the marked letters of text) in the app process
// (src-tauri/src/redact.rs). The window names pages and boxes; what is taken out never comes back
// to it.

import { invoke } from "@tauri-apps/api/core";
import type { AppliedView, PlanView, RedactApi } from "./redact";

export const redactApi: RedactApi = {
  plan(doc, marks, options) {
    return invoke<PlanView>("redact_plan", {
      doc,
      marks,
      fill: options.fill,
      flattenRefused: options.flattenRefused,
      clearSharedFields: options.clearSharedFields,
      partial: options.partial,
      foreign: options.foreign,
    });
  },
  apply(doc, id) {
    return invoke<AppliedView>("redact_apply", { doc, id });
  },
};
