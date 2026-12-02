(ns sample.branches)

#?(:cljs (do)
   :clj (if condition 0 0))

(do)
#_(do)
#?(:cljs #_(do) (let* [cljs-local 1] nil)
   :clj (let* [jvm-local 2] nil))
