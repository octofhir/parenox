(ns portable.numeric-predicates)

(defn signs [n]
  [(neg? n) (pos? n)])

(prn [:signs (signs -9223372036854775808) (signs -1) (signs 0)
      (signs 1) (signs 9223372036854775807)])

(let [lo -9223372036854775808
      hi 9223372036854775807]
  (prn [:crossed (compare lo hi) (compare hi lo) (compare lo lo)
        (compare hi hi) (compare -1 0) (compare 0 1)])
  (prn [:nil (compare nil nil) (compare nil lo) (compare hi nil)]))

(defn compiled-compare [x y]
  (compare (do (prn :compiled-left) x)
           (do (prn :compiled-right) y)))

(prn [:effects (compare (do (prn :script-left) 1) (do (prn :script-right) 0))
      (compiled-compare nil 1)])

(defn use-numeric-functions [neg pos cmp x]
  [(neg x) (pos x) (cmp x 0)])

(prn [:indirect (use-numeric-functions clojure.core/neg? pos? compare -1)
      (use-numeric-functions neg? clojure.core/pos? clojure.core/compare 1)])
