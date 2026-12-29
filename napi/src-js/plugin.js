// Authoring helpers for native oxstyle JavaScript plugins.
//
// A plugin module default-exports `definePlugin({ meta, rules })`. Rules are
// plain objects created with `defineRule`; oxstyle loads them through the
// `jsPlugins` configuration key, projects read-only model views into them and
// applies all lint policy in the Rust host.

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
 * @template {import("./plugin.d.ts").Plugin} T
 * @param {T} plugin
 * @returns {T}
 */
export function definePlugin(plugin) {
  return plugin
}

const api = { definePlugin, defineRule }

export default api
