(ns portable.vector-as)

(defn describe [[x :as xs]]
  [x xs (conj xs :added)])

(prn [:shapes (describe nil) (describe '(1 2)) (describe [1 2])])
(let [input (find {:k nil} :k)
      inspect (fn [[x :as xs]]
                [x (val xs) (instance? clojure.lang.MapEntry xs)])]
  (prn [:entry (inspect input)]))

(defn rotate [[head :as xs] n previous original]
  (if (= n 0)
    [[head xs] (previous) (original)]
    (recur [n head] (- n 1)
           (fn [] [head xs])
           (if (= n 2) (fn [] xs) original))))

(prn [:recur (rotate '(:initial :discarded) 2 (fn [] nil) (fn [] nil))])

(letfn [(returning [[x :as xs]]
          (fn [] (neighbor [x xs])))
        (neighbor [[label raw :as args]]
          [label raw args])]
  (prn [:letfn ((returning '(a b)))]))

(defn modes
  ([[x :as args]]
   [:fixed x args])
  ([[x :as args] marker & [y & r :as extra]]
   [:variadic x args marker y r extra]))

(prn [:modes (modes [1 2])
      (modes '(1 2) :mark)
      (modes '(1 2) :mark :first :second :third)])

(defn replace-rest [n & [x :as xs]]
  (if (= n 0)
    [x xs]
    (recur (- n 1) [7 9])))

(prn [:rest-recur (replace-rest 0 :initial) (replace-rest 2 :initial)])

(prn [:shadow ((fn [[x :as x]] x) [1 2])
      ((fn [[x x :as args]] [x args]) [1 2])
      ((fn [[x :as args] args] [x args]) [1 2] :plain)
      ((fn [[x :as a] [x :as b]] [x a b]) [1 2] [3 4])])

(let [[x & tail :as raw] [1 2 3]
      [:as scalar] 42
      [] :ignored]
  (prn [:let x tail raw scalar]))

(when-let [[x :as xs] (do (prn :init) [])]
  (prn [:when-let x xs]))
(when-let [[x :as xs] false]
  (prn :unreached))
(let [xs :outer]
  (prn [:if-let
        (if-let [[x :as xs] (do (prn :false-init) false)]
          [x xs]
          xs)]))
