(ns portable.if-let)

(let [x :outer]
  (prn (if-let [[x] (do (prn :init) [nil])] [:then x] [:else x]))
  (prn (if-let [[x] []] [:then x] [:else x]))
  (prn (if-let [[x] false] [:then x] [:else x]))
  (prn (if-let [[x] nil] [:then x] [:else x]))
  (prn (if-let [x (seq [])] [:then x] [:else x]))
  (prn (if-let [x nil] [:then x])))

(prn [:unpack
      (if-let [[a b & xs] '(1 2 3 4)] [a b xs])
      (if-let [[a b & xs] [1]] [a b xs])
      (if-let [[a b & xs] '()] [a b xs])
      (if-let [[a b & xs] [1 2]] [a b xs])
      (if-let [[a b] [1 2 3]] [a b])])

(prn [:seq (seq nil) (seq []) (seq '()) (seq [nil]) (seq '(1 2)) (seq [false])])
(let [is-empty clojure.core/empty?]
  (prn [:empty (is-empty nil) (is-empty []) (is-empty '()) (is-empty {})
        (is-empty [nil]) (is-empty {:x nil})]))

(let [a :outside
      match-value (fn [xs]
                    (if-let [[a b & tail] (do (prn :compiled-init) xs)]
                      (fn [] [a b tail])
                      (fn [] a)))]
  (prn [:captures ((match-value '(1 nil 3 4))) ((match-value false))]))

(defn walk [n total]
  (if-let [[x] (if (< 0 n) [n] nil)]
    (recur (- x 1) (+ total x))
    (if (< n 0) total (recur -1 (+ total 10)))))

(prn [:tail
      (loop [n 3 total 0]
        (if-let [[x] (if (< 0 n) [n] nil)]
          (recur (- x 1) (+ total x))
          (if (< n 0) total (recur -1 (+ total 10)))))
      (walk 3000 0)])

(ns portable.if-let-shadowed
  (:refer-clojure :exclude [if-let seq]))

(defn if-let [x] [:shadow x])
(defn seq [x] [:shadow x])

(prn [(if-let :local)
      (seq :local)
      (clojure.core/if-let [x (clojure.core/seq [1])] x)])
