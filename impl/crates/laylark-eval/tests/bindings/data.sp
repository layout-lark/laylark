.subckt unit a
M1 a a 0 0 nmos
M2 a a 0 0 nmos
.ends
.subckt parent a b
X1 a unit
X2 b unit
.ends
.subckt middle a b
Xrow<0:1> a,b unit
.ends
