(ns portable.wrong-arity)

(defn choose
  ([] :zero)
  ([a b c] [a b c]))

((do (prn :target) choose)
 (do (prn :first-argument) 1)
 (do (prn :second-argument) 2))
