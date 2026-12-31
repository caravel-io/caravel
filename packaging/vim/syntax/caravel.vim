" Manifests are Luau. Vim knows that since 9.1, and Lua before. On top of it come the resources and their parameters.
if exists("b:current_syntax")
  finish
endif
runtime! syntax/luau.vim
if !exists("b:current_syntax")
  runtime! syntax/lua.vim
endif

" Everywhere but in comments and texts.
syntax cluster caravelNot contains=luaComment,luaCommentDelimiter,luaCommentRegion,luaString,luaString2,luaTodo,luaSpecial,luauComment,luauString,luauTodo,luauSpecial
syntax match caravelParameter "\%(^\s\+\|[{,]\s*\)\@<=\l[a-z0-9_]*\ze\s*==\@!" containedin=ALLBUT,@caravelNot
syntax match caravelModule "\<caravel\>" containedin=ALLBUT,@caravelNot
syntax match caravelResource "\%(\<caravel\.\w\+\.\)\@<=\u\w*" containedin=ALLBUT,@caravelNot
syntax match caravelResource "\%(\<caravel\.\)\@<=try\>" containedin=ALLBUT,@caravelNot

highlight default link caravelModule Special
highlight default link caravelResource Type
highlight default link caravelParameter Identifier
let b:current_syntax = "caravel"
