(ns demo.base-math)

(prn :loaded-base)
(def offset #?(:clj 3 :default 100))
(defn plus [a b] (+ a b offset))
