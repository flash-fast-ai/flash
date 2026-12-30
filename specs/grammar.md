# FLASH grammar, version 0.2

Notation: `x*` zero or more, `x?` optional, `x | y` choice, `'x'` literal text. The parser is
recursive descent with one token of lookahead (two to recognize a named argument, and
as many as a parameter list has to recognize a function value).

## Syntax

```text
program   = (item end)*
item      = 'fn' NAME '(' params? ')' (':' type)? body
          | 'struct' NAME ':' (fields | NEWLINE INDENT (fields end)* DEDENT)
          | 'test' STRING body
          | stmt
params    = param (',' param)* ','?
param     = 'mut'? NAME (':' type)?
fields    = group (',' group)*
group     = NAME (',' NAME)* ':' type
type      = (NAME | '[' type ']' | '[' type ':' type ']') '?'*

body      = '=>' (stmt | NEWLINE INDENT (stmt end)* DEDENT)
end       = NEWLINE | nothing, after a DEDENT or before a DEDENT or the end of the file

stmt      = ('let' | 'mut') NAME (':' type)? '=' expr
          | 'while' cond body
          | 'for' NAME (',' NAME)* 'in' expr (('..' | '..=') expr)? body
          | 'ret' expr?
          | 'break' | 'continue'
          | expr (assign expr)?
assign    = '=' | '+=' | '-=' | '*=' | '/=' | '%=' | '&=' | '|=' | '^=' | '<<=' | '>>='
cond      = ('let' NAME '=')? expr

expr      = binary operators over unary; levels in language.md, "Operators"
            the right side of '??' may also be 'ret' expr? | 'break' | 'continue'
unary     = ('-' | '!' | '~') unary | postfix
postfix   = primary ('.' NAME ('(' args? ')')? | '[' index ']' | '?' | '!')*
index     = expr | expr? '..' expr?
primary   = INT | FLOAT | CHAR | STRING | 'true' | 'false' | 'none'
          | NAME | NAME '(' args? ')' | '(' expr ')' | if
          | '[' (expr (',' expr)* ','?)? ']'
          | '[' (':' | expr ':' expr (',' expr ':' expr)* ','?) ']'
if        = 'if' cond body (NEWLINE? 'else' (body | if))?
args      = arg (',' arg)* ','?
arg       = (NAME ':')? 'mut'? (expr | function)
function  = (NAME | '(' (NAME (',' NAME)*)? ')') body
```

A block that ends with `DEDENT` also ends the expression it is part of, except inside brackets.
`NEWLINE? 'else'` applies only outside one-line bodies. Inside one, `else` must be on the same line.
A minus sign directly before an integer literal is part of the literal, so `-128` is a valid `i8`.

## Tokens

```text
NAME    = [A-Za-z_] [A-Za-z0-9_]*            not a keyword or reserved word; after '.', any word
INT     = [0-9] [0-9_]* | 0x… | 0b… | 0o…    at most 64 bits
FLOAT   = digits '.' digits exponent? | digits exponent
CHAR    = "'" one character or escape "'"
STRING  = '"' (character | escape | '{' expr (':' format)? '}')* '"'      on one line
        | '"""' any text '"""'                               as written, without common indentation
format  = '.' digits 'f'? | ('<' | '>' | '0')? digits
escape  = \n \t \r \0 \\ \" \' \{ \} \u{hex}
comment = '#' to the end of the line
```

## Layout

The lexer produces `NEWLINE`, `INDENT` and `DEDENT`:

1. Blank lines and lines with only a comment are ignored.
2. A line end is ignored inside brackets and after a binary operator, `=` or `,`. Exception: inside
   brackets, `=>` at the end of a line opens a block if the next line is indented further. That block
   ends at a line with less indentation or at the closing bracket.
3. Otherwise it produces `NEWLINE`. If the next line is indented further, `INDENT` follows; this is
   an error unless the line ended in `=>` or `:`. If it is indented less, one `DEDENT` follows per
   closed block, and the indentation must match an open block.
4. Tabs in indentation are an error.

## Limits

Files up to 4 GiB; nesting up to 256 levels; 10 000 operators in one unbracketed chain.
