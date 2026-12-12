v2
(pub guard (x:u64 y:u64) u64 () (if (! (== y 0u)) ((ret (/ x y))) ((ret x))))
