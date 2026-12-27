set termguicolors number cursorline laststatus=2 noshowmode cmdheight=0
set wrap linebreak breakindent
set fillchars=lastline:·
set title titlestring=%t\ —\ Neovim
syntax enable
highlight Normal guifg=#DFE8F0 guibg=#101A26
highlight Comment guifg=#8CA3B7 gui=italic
highlight Constant guifg=#F0C795
highlight Identifier guifg=#CCDCE9
highlight Function guifg=#92D5C9
highlight Statement guifg=#92D5C9 gui=bold
highlight Type guifg=#98BDE4
highlight Special guifg=#D6B7D8
highlight LineNr guifg=#657C90
highlight CursorLineNr guifg=#92D5C9
highlight CursorLine guibg=#1A2D3F
highlight StatusLine guifg=#B3C7D8 guibg=#1C2C3C gui=NONE
highlight User1 guifg=#101A26 guibg=#92D5C9 gui=bold
set statusline=%1*\ NVIM\ %*\ \ %f\ %m%=%y\ \ %l:%c
