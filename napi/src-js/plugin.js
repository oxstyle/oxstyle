// Authoring helpers for native oxstyle JavaScript plugins.
//
// A plugin module default-exports `definePlugin({ meta, rules })`. Rules are
// plain objects created with `defineRule`; oxstyle loads them through the
// `jsPlugins` configuration key, projects read-only model views into them and
// applies all lint policy in the Rust host.

const PLUGIN_SOURCE = Symbol.for("oxstyle.plugin.source")
const SELF_URL = import.meta.url

function callerModuleUrl() {
  const previous = Error.prepareStackTrace
  try {
    Error.prepareStackTrace = (_, stack) => stack
    const error = new Error()
    Error.captureStackTrace(error, callerModuleUrl)
    const stack = error.stack
    if (!Array.isArray(stack)) return undefined
    for (const frame of stack) {
      const file = frame?.getFileName?.() ?? frame?.getScriptNameOrSourceURL?.()
      if (
        typeof file === "string" &&
        file.length > 0 &&
        file !== SELF_URL &&
        !file.startsWith("node:")
      ) {
        return file
      }
    }
  } catch {
    // A runtime without structured stacks falls back to serializing inline plugins.
  } finally {
    Error.prepareStackTrace = previous
  }
  return undefined
}

/**
 * Defines a native oxstyle rule while preserving its inferred type.
 *
 * @template {import("./plugin.d.ts").Rule} T
 * @param {T} rule
 * @returns {T}
 */
export function defineRule(rule) {
  return rule
}

/**
 * Defines a native oxstyle plugin while preserving its inferred type.
 *
 * The returned plugin remembers the module that defined it, so the first-party
 * test harness can load that same module through the production `jsPlugins`
 * path instead of mocking nodes.
 *
 * @template {import("./plugin.d.ts").Plugin} T
 * @param {T} plugin
 * @returns {T}
 */
export function definePlugin(plugin) {
  if (plugin !== null && typeof plugin === "object") {
    const source = callerModuleUrl()
    if (source !== undefined) {
      try {
        Object.defineProperty(plugin, PLUGIN_SOURCE, {
          value: source,
          enumerable: false,
          configurable: false,
          writable: false,
        })
      } catch {
        // Frozen or non-extensible plugin objects keep working with explicit paths.
      }
    }
  }
  return plugin
}

const api = { definePlugin, defineRule }

export default api
