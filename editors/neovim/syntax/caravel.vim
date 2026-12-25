" Manifests are Luau.
if exists("b:current_syntax")
  finish
endif
runtime! syntax/luau.vim
let b:current_syntax = "caravel"
