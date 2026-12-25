-- Caravel support for Neovim 0.11+: the `caravel` filetype for *.cvl files, and
-- luau-lsp with type definitions from the installed `caravel`.
if vim.g.loaded_caravel then
  return
end
vim.g.loaded_caravel = true

vim.filetype.add({ extension = { cvl = "caravel" } })

-- Use a Luau Tree-sitter parser for highlighting if one is installed.
vim.treesitter.language.register("luau", "caravel")

if not vim.lsp.config or vim.fn.executable("luau-lsp") == 0 then
  return
end

local cache = vim.fn.stdpath("cache") .. "/caravel"

local function write(name, lines)
  vim.fn.mkdir(cache, "p")
  local path = cache .. "/" .. name
  vim.fn.writefile(lines, path)
  return path
end

-- Written on each start so they always match the installed version.
local function export(name, args)
  local result = vim.system(vim.list_extend({ "caravel", "editor", "types" }, args), { text = true }):wait()
  if result.code ~= 0 then
    return nil
  end
  return write(name, vim.split(result.stdout, "\n"))
end

-- luau-lsp only resolves require() to .lua and .luau files. Caravel resolves it at run
-- time, so drop those reports.
local function without_require_errors(items)
  return vim.tbl_filter(function(d)
    return not d.message:find("Unknown require", 1, true)
  end, items or {})
end

-- The nearest Caravel.toml marks the base. Without one, the highest init.cvl does,
-- because folders loaded with require() may have their own. A lone file uses its folder.
local function root(bufnr)
  local file = vim.api.nvim_buf_get_name(bufnr)
  local marked = vim.fs.root(file, "Caravel.toml")
  if marked then
    return marked
  end
  local found = vim.fs.find("init.cvl", { upward = true, limit = math.huge, path = vim.fs.dirname(file) })
  if #found > 0 then
    return vim.fs.dirname(found[#found])
  end
  return vim.fs.dirname(file)
end

vim.lsp.config("caravel_luau", {
  cmd = function(dispatchers, config)
    -- Strict mode is what reports misspelled properties and wrong values. A
    -- .luaurc in the project, or --!nonstrict in a file, overrides it.
    local base = write("base.luaurc", { '{ "languageMode": "strict" }' })
    local cmd = { "luau-lsp", "lsp", "--base-luaurc=" .. base }
    if vim.fn.executable("caravel") == 1 then
      local types = export("caravel.d.luau", {})
      if types then
        table.insert(cmd, "--definitions=@caravel=" .. types)
      end
      -- Older versions have no --docs; completion then just lacks descriptions.
      local docs = export("caravel.docs.json", { "--docs" })
      if docs then
        table.insert(cmd, "--docs=" .. docs)
      end
    else
      vim.notify("caravel: not found on PATH, so resources will not be completed", vim.log.levels.WARN)
    end
    return vim.lsp.rpc.start(cmd, dispatchers, { cwd = config.root_dir })
  end,
  filetypes = { "caravel" },
  get_language_id = function()
    return "luau"
  end,
  root_dir = function(bufnr, on_dir)
    on_dir(root(bufnr))
  end,
  handlers = {
    ["textDocument/publishDiagnostics"] = function(err, result, ctx)
      result.diagnostics = without_require_errors(result.diagnostics)
      vim.lsp.handlers["textDocument/publishDiagnostics"](err, result, ctx)
    end,
    ["textDocument/diagnostic"] = function(err, result, ctx)
      if result and result.items then
        result.items = without_require_errors(result.items)
      end
      vim.lsp.handlers["textDocument/diagnostic"](err, result, ctx)
    end,
  },
  settings = {
    ["luau-lsp"] = { platform = { type = "standard" } },
  },
})
vim.lsp.enable("caravel_luau")
