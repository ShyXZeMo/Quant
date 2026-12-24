// Vite copies the two legacy entry points' public scripts verbatim. Check
// each page's global scope separately, exactly with the scripts it loads.
import assert from 'node:assert/strict'
import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { join, resolve } from 'node:path'
import ts from 'typescript'

const referenced = new Set()
const errors = []
const globals = new Set([2300, 2304, 2393, 2448, 2451, 2552])
function invalidModuleMember(diagnostic) {
    if (![2339, 2551].includes(diagnostic.code)) return false
    const { file, start } = diagnostic
    // The workbench modules expose explicit methods across classic scripts.
    return /\bQuant\w+\s*\??\.\s*$/.test(file.text.slice(Math.max(0, start - 72), start))
}
for (const page of ['index.html', 'research/index.html', 'connect/index.html']) {
    const html = readFileSync(page, 'utf8')
    const ids = new Set()
    for (const [, id] of html.matchAll(/\sid="([^"]+)"/g)) {
        assert(!ids.has(id), page + ' 重复的元素 id ' + id)
        ids.add(id)
    }
    const scripts = []
    for (const [, url] of html.matchAll(/(?:src|href)="(\/desk\/[^"]+\.(?:js|css))"/g)) {
        const path = resolve('public' + url)
        assert(existsSync(path), page + ' 缺少资源 ' + url)
        referenced.add(path)
        if (url.endsWith('.js')) {
            assert(!scripts.includes(path), page + ' 重复加载 ' + url)
            scripts.push(path)
        }
    }
    assert(scripts.length, page + ' 没有加载脚本')
    const program = ts.createProgram(scripts, {
        allowJs: true,
        checkJs: true,
        noEmit: true,
        target: ts.ScriptTarget.ESNext,
        types: [],
        skipLibCheck: true,
    })
    errors.push(...program.getSyntacticDiagnostics())
    // These are classic scripts with dynamic UI objects. At this boundary
    // enforce name resolution and declarations, leaving data types to Vue.
    for (const file of program.getSourceFiles()) {
        if (file.isDeclarationFile) continue
        errors.push(
            ...program
                .getSemanticDiagnostics(file)
                .filter((d) => globals.has(d.code) || invalidModuleMember(d)),
        )
    }
}
for (const file of readdirSync('public/desk', { recursive: true })) {
    if (/\.(js|css)$/.test(file))
        assert(referenced.has(resolve(join('public/desk', file))), '未引用的资源 ' + file)
}
if (errors.length) {
    console.error(
        ts.formatDiagnostics(errors, {
            getCanonicalFileName: (f) => f,
            getCurrentDirectory: () => process.cwd(),
            getNewLine: () => '\n',
        }),
    )
    process.exitCode = 1
} else console.log('工作台与回测研究共检查 ' + referenced.size + ' 个资源。')
