#!/usr/bin/env node
import { installBundle } from "./runtime.js";

try {
  const binaryPath = await installBundle();
  console.error(`nuwax-harness ready at ${binaryPath}`);
} catch (error) {
  // Installation remains usable offline, but the launcher no longer downloads
  // on first use: it reports the missing files and how to restore them.
  console.error(`nuwax-harness postinstall: ${error.message}`);
}
