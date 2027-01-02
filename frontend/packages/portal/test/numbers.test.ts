// `{count && <p>…</p>}` shows a lone "0" where nothing should be. `{count > 0 && …}` does not.
import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import ts from "typescript";

const root = path.join(import.meta.dirname, "../../..");

for (const portal of ["admin-portal", "reseller-portal", "customer-portal"]) {
  test(`no number stands for "nothing" on a screen of the ${portal}`, () => {
    const { config } = ts.readConfigFile(path.join(root, portal, "tsconfig.json"), ts.sys.readFile);
    const { fileNames, options } = ts.parseJsonConfigFileContent(config, ts.sys, path.join(root, portal));
    const program = ts.createProgram(fileNames, options);
    const types = program.getTypeChecker();
    // A part that a caller hands over (ReactNode) can be a number too, but is no count.
    const isCount = (node: ts.Node) => {
      const type = types.getTypeAtLocation(node);
      const kinds = type.isUnion() ? type.types : [type];
      const number = (kind: ts.Type) => (kind.flags & ts.TypeFlags.NumberLike) !== 0;
      const nothing = (kind: ts.Type) => (kind.flags & (ts.TypeFlags.Undefined | ts.TypeFlags.Null)) !== 0;
      return kinds.some(number) && kinds.every((kind) => number(kind) || nothing(kind));
    };
    let screens = 0;
    const found: string[] = [];
    for (const file of program.getSourceFiles()) {
      if (!file.fileName.endsWith(".tsx") || /\/node_modules\/(?!@resellermail\/)/.test(file.fileName)) continue;
      screens += 1;
      // `shown`: what this gives is put on the screen. In `a && b && c` each of the first two can be.
      const look = (node: ts.Node, shown: boolean) => {
        const and = ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken;
        if (and) {
          const last = ts.isBinaryExpression(node.left) && node.left.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken ? node.left.right : node.left;
          if (shown && isCount(last)) found.push(`${path.relative(root, file.fileName)}:${file.getLineAndCharacterOfPosition(node.getStart()).line + 1}`);
        }
        ts.forEachChild(node, (child) => {
          const on = ts.isJsxExpression(node) ? !ts.isJsxAttribute(node.parent)
            : and || ts.isParenthesizedExpression(node) ? shown
            : ts.isConditionalExpression(node) ? shown && child !== node.condition
            : false;
          look(child, on);
        });
      };
      look(file, false);
    }
    assert.ok(screens > 50, `only ${screens} files were looked at`);
    assert.deepEqual(found, []);
  });
}
