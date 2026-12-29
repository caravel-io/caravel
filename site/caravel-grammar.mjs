// Added to the Luau highlighting: resource names, and the parameters given to them.
const outsideText = "L:source.luau -string -comment";
const parameter = { match: "\\b[a-z_]\\w*(?=\\s*=(?!=))", name: "entity.other.attribute-name.caravel" };

export const caravelGrammar = {
  name: "caravel-luau",
  scopeName: "source.luau.caravel",
  injectTo: ["source.luau"],
  injectionSelector: outsideText,
  patterns: [
    {
      match: "\\b(caravel)(\\.)(core)(\\.)([A-Z]\\w*)",
      captures: {
        1: { name: "variable.other.caravel" },
        3: { name: "variable.other.caravel" },
        5: { name: "entity.name.function.caravel" },
      },
    },
    {
      match: "\\b(caravel)(\\.)(try)\\b",
      captures: {
        1: { name: "variable.other.caravel" },
        3: { name: "entity.name.function.caravel" },
      },
    },
    // `name = ` at the start of an indented line, or after `{` or `,`.
    { ...parameter, match: `^\\s+${parameter.match}` },
    { ...parameter, match: `(?<=[{,]\\s)${parameter.match}` },
    { ...parameter, match: `(?<=[{,])${parameter.match}` },
  ],
};
