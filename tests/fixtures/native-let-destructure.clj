(ns portable.let-destructure)

(prn [:interpreted
      (let [[x y & xs] (do (prn :initializer) [1 nil 3 4])
            z (do (prn [:second (first xs)]) (first xs))
            [x w] [z 5]]
        [x y w xs])
      (let [[x & xs] '(false)] [x xs])
      (let [[a b & xs] nil] [a b xs])
      (let [[] 42] :empty-pattern)
      (let [[x x] [1 2]] x)])

(defn capture [xs]
  (let [[x & tail] xs
        [a b] tail]
    (fn [] [x a b tail])))

(defn staged [xs]
  (let [outside :outer]
    [:first
     (let [[outside & tail] xs [] :unused] [outside tail])
     outside]))

(prn [:compiled ((capture '(1 2 3 4))) (staged [1 2 3])])

(defn step [n]
  (let [[next] [(inc n)]]
    (if (< n 3) (recur next) n)))

(prn [:tails
      (loop [n 0]
        (let [[if-let] [(fn [x] (inc x))]
              [next] [(if-let n)]]
          (if (< n 3) (recur next) n)))
      (step 0)])

(prn [:map-entry
      (let [[k v & xs] (find {:k 41} :k)] [k v xs])
      ((fn [entry] (clojure.core/let [[k & xs] entry] [k xs]))
       (find {:a nil} :a))])
(prn [:raw-let (let* [x :symbol] x)])
