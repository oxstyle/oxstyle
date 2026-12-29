export default {
  overrides: [
    { files: ["*.html", "**/*.html"], customSyntax: "postcss-html" },
    { files: ["*.vue", "**/*.vue"], customSyntax: "postcss-html" },
  ],
};
