-- 表达式求值（纯函数，可单测）
--
-- 与 main.lua 分开的原因：
--   ① 求值逻辑是纯函数，不该和 kf.* 的 UI 调用混在一起；
--   ② 拆出来后可以直接在测试里 require 它逐条断言，
--      不必绕道 suggest.show（那要走命令框，测试环境不可用）。
--
-- 文法（优先级由低到高）：
--   expr    := term (("+"|"-") term)*
--   term    := unary (("*"|"/"|"%") unary)*
--   unary   := "-" unary | power
--   power   := primary ("^" unary)?        -- 右结合：2^3^2 = 2^9
--   primary := number | "(" expr ")"

local M = {}

local Parser = {}
Parser.__index = Parser

local function new_parser(s)
    return setmetatable({ s = s, i = 1, n = #s }, Parser)
end

function Parser:skip_ws()
    while self.i <= self.n do
        local c = self.s:sub(self.i, self.i)
        if c == " " or c == "\t" then self.i = self.i + 1 else break end
    end
end

function Parser:peek()
    self:skip_ws()
    if self.i > self.n then return nil end
    return self.s:sub(self.i, self.i)
end

function Parser:eat(c)
    if self:peek() == c then self.i = self.i + 1; return true end
    return false
end

function Parser:number()
    self:skip_ws()
    local start = self.i
    local seen_dot = false
    while self.i <= self.n do
        local c = self.s:sub(self.i, self.i)
        if c:match("%d") then
            self.i = self.i + 1
        elseif c == "." and not seen_dot then
            seen_dot = true; self.i = self.i + 1
        else
            break
        end
    end
    if self.i == start then return nil end
    local txt = self.s:sub(start, self.i - 1)
    if not txt:match("%d") then return nil end
    return tonumber(txt)
end

local parse_expr

function Parser:primary()
    self:skip_ws()
    if self:eat("(") then
        local v, err = parse_expr(self)
        if not v then return nil, err end
        if not self:eat(")") then return nil, "缺少右括号" end
        return v
    end
    local n = self:number()
    if n then return n end
    return nil, "这里应该是一个数字"
end

function Parser:power()
    local base, err = self:primary()
    if not base then return nil, err end
    if self:eat("^") then
        local exp, e2 = self:unary()
        if not exp then return nil, e2 end
        return base ^ exp
    end
    return base
end

function Parser:unary()
    self:skip_ws()
    if self:eat("-") then
        local v, err = self:unary()
        if not v then return nil, err end
        return -v
    end
    return self:power()
end

function Parser:term()
    local v, err = self:unary()
    if not v then return nil, err end
    while true do
        local op = self:peek()
        if op == "*" or op == "/" or op == "%" then
            self.i = self.i + 1
            local rhs, e2 = self:unary()
            if not rhs then return nil, e2 end
            if op == "*" then v = v * rhs
            elseif op == "/" then
                if rhs == 0 then return nil, "除数为 0" end
                v = v / rhs
            else
                if rhs == 0 then return nil, "取模的除数为 0" end
                v = v % rhs
            end
        else
            break
        end
    end
    return v
end

function parse_expr(self)
    local v, err = self:term()
    if not v then return nil, err end
    while true do
        local op = self:peek()
        if op == "+" or op == "-" then
            self.i = self.i + 1
            local rhs, e2 = self:term()
            if not rhs then return nil, e2 end
            if op == "+" then v = v + rhs else v = v - rhs end
        else
            break
        end
    end
    return v
end

--- 求值。成功返回 number, nil；失败返回 nil, 错误文本。
function M.evaluate(src)
    if src == nil or src:match("^%s*$") then return nil, "请输入算式" end
    local p = new_parser(src)
    local v, err = parse_expr(p)
    if not v then return nil, err end
    p:skip_ws()
    if p.i <= p.n then return nil, "无法解析：" .. p.s:sub(p.i) end
    return v, nil
end

--- 数字格式化。
---
--- 0.1+0.2 在 IEEE754 下是 0.30000000000000004，直接 tostring 会吓到用户。
--- 整数去掉 .0；其余 10 位有效数字再去尾零。
function M.fmt(v)
    if v ~= v then return "NaN" end
    if v == math.huge then return "∞" end
    if v == -math.huge then return "-∞" end
    if v == math.floor(v) and math.abs(v) < 1e15 then
        return string.format("%d", v)
    end
    return string.format("%.10g", v)
end

return M